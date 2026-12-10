//! Multi-NVR Device Manager, connection testing, ISAPI discovery, and offline Device Tree.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use secrecy::SecretString;
use thiserror::Error;
use tokio::sync::Semaphore;
use uuid::Uuid;

use crate::core::{Camera, CoreError, Device, DeviceReachability, DeviceUpsert, HttpScheme};
use crate::providers::isapi::{
    CameraRenameReport, DeviceInfo, DiscoveryReport, IsapiClient, IsapiEndpoint, IsapiScheme,
    ProviderError,
};
use crate::providers::manual::ManualChannelSpec;
use crate::security::crypto::DataEncryptionKey;
use crate::storage::{DbWorker, StorageError, repositories};

const MAX_CONCURRENT_DISCOVERIES: usize = 4;

#[derive(Debug, Error)]
pub enum DeviceError {
    #[error("domain error: {0}")]
    Core(#[from] CoreError),

    #[error("storage error: {0}")]
    Storage(#[from] StorageError),

    #[error("provider error: {0}")]
    Provider(#[from] ProviderError),

    #[error("device {0} not found")]
    NotFound(Uuid),

    #[error("stale discovery result discarded (device was modified or deleted)")]
    StaleResponse,
}

#[derive(Debug, Clone)]
pub struct CameraRenameOutcome {
    pub isapi_report: Option<CameraRenameReport>,
    pub local_updated: bool,
}

#[derive(Debug, Clone)]
pub struct DeviceTreeGroup {
    pub device: Device,
    pub reachability: DeviceReachability,
    pub cameras: Vec<Camera>,
}

/// Coordinates NVR CRUD, credential encryption/decryption, and bounded ISAPI discovery.
pub struct DeviceManager {
    db: Arc<DbWorker>,
    dek: DataEncryptionKey,
    discovery_semaphore: Arc<Semaphore>,
    generations: std::sync::Mutex<HashMap<Uuid, Arc<AtomicU64>>>,
}

impl DeviceManager {
    pub fn new(db: Arc<DbWorker>, dek: DataEncryptionKey) -> Self {
        Self {
            db,
            dek,
            discovery_semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT_DISCOVERIES)),
            generations: std::sync::Mutex::new(HashMap::new()),
        }
    }

    pub fn update_dek(&mut self, dek: DataEncryptionKey) {
        self.dek = dek;
    }

    fn generation_counter(&self, device_id: Uuid) -> Arc<AtomicU64> {
        let mut map = self
            .generations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        map.entry(device_id)
            .or_insert_with(|| Arc::new(AtomicU64::new(1)))
            .clone()
    }

    fn bump_generation(&self, device_id: Uuid) -> u64 {
        let counter = self.generation_counter(device_id);
        counter.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Loads cached NVR and Camera inventory from SQLite immediately (offline-first).
    pub async fn load_offline_tree(
        &self,
        reachability_map: &HashMap<Uuid, DeviceReachability>,
    ) -> Result<Vec<DeviceTreeGroup>, DeviceError> {
        let (devices, cameras) = self
            .db
            .execute(|conn| {
                let devs = repositories::list_devices(conn)?;
                let cams = repositories::list_all_cameras(conn)?;
                Ok((devs, cams))
            })
            .await?;

        let mut cams_by_dev: HashMap<Uuid, Vec<Camera>> = HashMap::new();
        for cam in cameras {
            cams_by_dev.entry(cam.device_id).or_default().push(cam);
        }

        let groups = devices
            .into_iter()
            .map(|device| {
                let reachability = reachability_map
                    .get(&device.id)
                    .copied()
                    .unwrap_or(DeviceReachability::Unknown);
                let cameras = cams_by_dev.remove(&device.id).unwrap_or_default();
                DeviceTreeGroup {
                    device,
                    reachability,
                    cameras,
                }
            })
            .collect();

        Ok(groups)
    }

    pub async fn save_device(&self, input: DeviceUpsert) -> Result<Device, DeviceError> {
        input.validate()?;
        let id = input.id;
        let dek = self.dek.clone();
        let saved = self
            .db
            .execute(move |conn| repositories::upsert_device(conn, &input, &dek))
            .await?;
        self.bump_generation(id);
        Ok(saved)
    }

    pub async fn affected_views(
        &self,
        device_id: Uuid,
    ) -> Result<Vec<(Uuid, String)>, DeviceError> {
        Ok(self
            .db
            .execute(move |conn| repositories::affected_views_for_device(conn, device_id))
            .await?)
    }

    pub async fn delete_device(&self, device_id: Uuid) -> Result<bool, DeviceError> {
        self.bump_generation(device_id);
        Ok(self
            .db
            .execute(move |conn| repositories::delete_device_transactional(conn, device_id))
            .await?)
    }

    pub async fn add_manual_camera(
        &self,
        device_id: Uuid,
        spec: ManualChannelSpec,
    ) -> Result<Camera, DeviceError> {
        Ok(self
            .db
            .execute(move |conn| repositories::upsert_manual_camera(conn, device_id, &spec))
            .await?)
    }

    pub async fn set_camera_alias(
        &self,
        camera_id: Uuid,
        alias: Option<String>,
    ) -> Result<(), DeviceError> {
        Ok(self
            .db
            .execute(move |conn| {
                repositories::update_camera_alias(conn, camera_id, alias.as_deref())
            })
            .await?)
    }

    /// Renames a camera locally in SQLite and optionally syncs the new name to the NVR
    /// channel, video input, and OSD overlay via ISAPI.
    pub async fn rename_camera(
        &self,
        camera_id: Uuid,
        new_name: &str,
        sync_nvr: bool,
        sync_osd: bool,
    ) -> Result<CameraRenameOutcome, DeviceError> {
        let clean = new_name.trim().to_string();
        if !sync_nvr {
            let alias_opt = (!clean.is_empty()).then_some(clean);
            self.set_camera_alias(camera_id, alias_opt).await?;
            return Ok(CameraRenameOutcome {
                isapi_report: None,
                local_updated: true,
            });
        }

        if clean.is_empty() {
            return Err(ProviderError::InvalidEndpoint(
                "camera name must not be empty when syncing to NVR".to_string(),
            )
            .into());
        }

        let dek = self.dek.clone();
        let (camera, device, password) = self
            .db
            .execute(move |conn| {
                let cam = repositories::get_camera(conn, camera_id)?
                    .ok_or(StorageError::NotFound("camera"))?;
                let dev = repositories::get_device(conn, cam.device_id)?
                    .ok_or(StorageError::NotFound("device"))?;
                let pw = repositories::get_device_password(conn, dev.id, &dek)?;
                Ok((cam, dev, pw))
            })
            .await?;

        let isapi_scheme = match device.http_scheme {
            HttpScheme::Http => IsapiScheme::Http,
            HttpScheme::Https => IsapiScheme::Https,
        };
        let endpoint = IsapiEndpoint::new(isapi_scheme, &device.host, device.http_port)?;
        let client = IsapiClient::new(endpoint, &device.username, password)?;
        let report = client
            .rename_camera(&camera.channel_id, &clean, sync_osd)
            .await?;

        self.db
            .execute(move |conn| {
                repositories::update_camera_name_and_alias(conn, camera_id, Some(&clean), None)
            })
            .await?;

        Ok(CameraRenameOutcome {
            isapi_report: Some(report),
            local_updated: true,
        })
    }

    /// Tests connection & Digest authentication against an unsaved endpoint configuration.
    pub async fn test_unsaved_connection(
        scheme: HttpScheme,
        host: &str,
        port: u16,
        username: &str,
        password: SecretString,
    ) -> Result<DeviceInfo, DeviceError> {
        let isapi_scheme = match scheme {
            HttpScheme::Http => IsapiScheme::Http,
            HttpScheme::Https => IsapiScheme::Https,
        };
        let endpoint = IsapiEndpoint::new(isapi_scheme, host, port)?;
        let client = IsapiClient::new(endpoint, username, password)?;
        Ok(client.get_device_info().await?)
    }

    /// Tests connection for a saved device, decrypting credentials only for the call.
    pub async fn test_device_connection(&self, device_id: Uuid) -> Result<DeviceInfo, DeviceError> {
        let dek = self.dek.clone();
        let (device, password) = self
            .db
            .execute(move |conn| {
                let dev = repositories::get_device(conn, device_id)?
                    .ok_or(StorageError::NotFound("device"))?;
                let pw = repositories::get_device_password(conn, device_id, &dek)?;
                Ok((dev, pw))
            })
            .await?;

        let info = Self::test_unsaved_connection(
            device.http_scheme,
            &device.host,
            device.http_port,
            &device.username,
            password,
        )
        .await?;

        let info_clone = info.clone();
        let _ = self
            .db
            .execute(move |conn| {
                repositories::update_device_info_only(conn, device_id, &info_clone)
            })
            .await;

        Ok(info)
    }

    /// Discovers cameras for a saved device with bounded concurrency and stale-response protection.
    pub async fn discover_device(&self, device_id: Uuid) -> Result<DiscoveryReport, DeviceError> {
        let gen_counter = self.generation_counter(device_id);
        let start_gen = gen_counter.load(Ordering::SeqCst);

        let dek = self.dek.clone();
        let (device, password) = self
            .db
            .execute(move |conn| {
                let dev = repositories::get_device(conn, device_id)?
                    .ok_or(StorageError::NotFound("device"))?;
                let pw = repositories::get_device_password(conn, device_id, &dek)?;
                Ok((dev, pw))
            })
            .await?;

        let _permit = self
            .discovery_semaphore
            .acquire()
            .await
            .map_err(|_| DeviceError::StaleResponse)?;

        let isapi_scheme = match device.http_scheme {
            HttpScheme::Http => IsapiScheme::Http,
            HttpScheme::Https => IsapiScheme::Https,
        };
        let endpoint = IsapiEndpoint::new(isapi_scheme, &device.host, device.http_port)?;
        let client = IsapiClient::new(endpoint, &device.username, password)?;
        let device_info = client.get_device_info().await?;

        if gen_counter.load(Ordering::SeqCst) != start_gen {
            tracing::warn!(%device_id, "discarding stale ISAPI device info response");
            return Err(DeviceError::StaleResponse);
        }

        // Persist recorder model, serial, and firmware immediately even if channel discovery
        // fails later due to firmware-specific ISAPI restrictions (e.g. HTTP 403/404).
        let info_for_db = device_info.clone();
        self.db
            .execute(move |conn| {
                repositories::update_device_info_only(conn, device_id, &info_for_db)
            })
            .await?;

        let report = client.discover_cameras_with_info(device_info).await?;

        if gen_counter.load(Ordering::SeqCst) != start_gen {
            tracing::warn!(%device_id, "discarding stale ISAPI discovery response");
            return Err(DeviceError::StaleResponse);
        }

        tracing::info!(
            %device_id,
            cameras = report.cameras.len(),
            complete = report.complete,
            "ISAPI discovery completed; reconciling camera registry"
        );

        let info_clone = report.device_info.clone();
        let cams_clone = report.cameras.clone();
        let complete = report.complete;
        let cam_count = cams_clone.len();

        self.db
            .execute(move |conn| {
                repositories::update_device_sync_metadata(conn, device_id, &info_clone, cam_count)?;
                repositories::reconcile_discovered_cameras(conn, device_id, &cams_clone, complete)?;
                Ok(())
            })
            .await?;

        Ok(report)
    }

    /// Lightweight background sync for startup: skips fetching static `deviceInfo` and
    /// `Streaming/channels` when already cached in SQLite, only refreshing channel names/status.
    pub async fn sync_device_background(
        &self,
        device_id: Uuid,
    ) -> Result<DiscoveryReport, DeviceError> {
        let gen_counter = self.generation_counter(device_id);
        let start_gen = gen_counter.load(Ordering::SeqCst);

        let dek = self.dek.clone();
        let (device, password, has_cached_cams) = self
            .db
            .execute(move |conn| {
                let dev = repositories::get_device(conn, device_id)?
                    .ok_or(StorageError::NotFound("device"))?;
                let pw = repositories::get_device_password(conn, device_id, &dek)?;
                let cams = repositories::list_cameras_for_device(conn, device_id)?;
                Ok((dev, pw, !cams.is_empty()))
            })
            .await?;

        let _permit = self
            .discovery_semaphore
            .acquire()
            .await
            .map_err(|_| DeviceError::StaleResponse)?;

        let isapi_scheme = match device.http_scheme {
            HttpScheme::Http => IsapiScheme::Http,
            HttpScheme::Https => IsapiScheme::Https,
        };
        let endpoint = IsapiEndpoint::new(isapi_scheme, &device.host, device.http_port)?;
        let client = IsapiClient::new(endpoint, &device.username, password)?;

        let has_static_info =
            device.model.is_some() && device.serial.is_some() && device.firmware.is_some();
        let device_info = if has_static_info {
            DeviceInfo {
                device_name: Some(device.name.clone()),
                device_type: None,
                model: device.model.clone(),
                serial_number: device.serial.clone(),
                firmware_version: device.firmware.clone(),
                firmware_released_date: None,
                mac_address: None,
            }
        } else {
            let info = client.get_device_info().await?;
            if gen_counter.load(Ordering::SeqCst) != start_gen {
                return Err(DeviceError::StaleResponse);
            }
            let info_for_db = info.clone();
            self.db
                .execute(move |conn| {
                    repositories::update_device_info_only(conn, device_id, &info_for_db)
                })
                .await?;
            info
        };

        let fetch_streaming = !has_cached_cams || device.last_successful_sync.is_none();
        let report = client
            .discover_cameras_with_options(device_info, fetch_streaming)
            .await?;

        if gen_counter.load(Ordering::SeqCst) != start_gen {
            return Err(DeviceError::StaleResponse);
        }

        let info_clone = report.device_info.clone();
        let cams_clone = report.cameras.clone();
        let complete = report.complete;
        let cam_count = cams_clone.len();

        self.db
            .execute(move |conn| {
                if !has_static_info {
                    repositories::update_device_sync_metadata(
                        conn,
                        device_id,
                        &info_clone,
                        cam_count,
                    )?;
                }
                repositories::reconcile_discovered_cameras(conn, device_id, &cams_clone, complete)?;
                Ok(())
            })
            .await?;

        Ok(report)
    }

    pub fn cancel_device_operations(&self, device_id: Uuid) {
        self.bump_generation(device_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::open_in_memory_and_migrate;

    #[tokio::test]
    async fn offline_tree_loads_without_network_and_preserves_multi_nvr_devices() {
        let conn = open_in_memory_and_migrate().expect("mem db");
        let db = Arc::new(DbWorker::start(conn));
        let dek = DataEncryptionKey::generate();
        let mgr = DeviceManager::new(db, dek);

        let d1 = Uuid::new_v4();
        let d2 = Uuid::new_v4();
        mgr.save_device(DeviceUpsert {
            id: d1,
            name: "NVR Alpha".to_string(),
            host: "192.168.1.10".to_string(),
            http_scheme: HttpScheme::Http,
            http_port: 80,
            rtsp_port: 554,
            username: "admin".to_string(),
            password: Some(SecretString::from("pw1".to_string())),
            enabled: true,
        })
        .await
        .expect("save d1");

        mgr.save_device(DeviceUpsert {
            id: d2,
            name: "NVR Beta".to_string(),
            host: "192.168.1.20".to_string(),
            http_scheme: HttpScheme::Https,
            http_port: 443,
            rtsp_port: 554,
            username: "viewer".to_string(),
            password: Some(SecretString::from("pw2".to_string())),
            enabled: true,
        })
        .await
        .expect("save d2");

        mgr.add_manual_camera(
            d1,
            ManualChannelSpec::validate("1", "Lobby", Some("101"), Some("102")).expect("spec"),
        )
        .await
        .expect("add manual cam");

        let tree = mgr
            .load_offline_tree(&HashMap::new())
            .await
            .expect("load offline tree");
        assert_eq!(tree.len(), 2);
        assert_eq!(tree[0].device.name, "NVR Alpha");
        assert_eq!(tree[0].reachability, DeviceReachability::Unknown);
        assert_eq!(tree[0].cameras.len(), 1);
        assert_eq!(tree[1].device.name, "NVR Beta");
    }
}
