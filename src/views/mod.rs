//! Saved Views CRUD, independent Draft Editor, and startup view resolution.

use std::collections::BTreeMap;
use std::sync::Arc;

use thiserror::Error;
use uuid::Uuid;

use crate::core::{AppSettings, CoreError, GridLayout, StreamQuality, View, ViewSlot};
use crate::storage::{DbWorker, StorageError, repositories};

#[derive(Debug, Error)]
pub enum ViewError {
    #[error("domain error: {0}")]
    Core(#[from] CoreError),

    #[error("storage error: {0}")]
    Storage(#[from] StorageError),

    #[error("view {0} not found")]
    NotFound(Uuid),

    #[error("shrinking layout to {target_layout} would remove {dropped_count} assigned camera(s)")]
    ShrinkConfirmationRequired {
        target_layout: u8,
        dropped_count: usize,
    },
}

/// Independent draft copy of a `View` for isolated editing before transaction save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewDraft {
    pub id: Uuid,
    pub is_new: bool,
    pub name: String,
    pub layout: GridLayout,
    pub sort_order: i64,
    pub slots: BTreeMap<u8, ViewSlot>,
    pub dirty: bool,
}

impl ViewDraft {
    pub fn new_empty(name: impl Into<String>, layout: GridLayout, sort_order: i64) -> Self {
        Self {
            id: Uuid::new_v4(),
            is_new: true,
            name: name.into(),
            layout,
            sort_order,
            slots: BTreeMap::new(),
            dirty: true,
        }
    }

    pub fn from_saved(view: &View) -> Self {
        let mut slots = BTreeMap::new();
        for slot in &view.slots {
            if slot.position < view.layout.count() {
                slots.insert(slot.position, slot.clone());
            }
        }
        Self {
            id: view.id,
            is_new: false,
            name: view.name.clone(),
            layout: view.layout,
            sort_order: view.sort_order,
            slots,
            dirty: false,
        }
    }

    pub fn set_name(&mut self, name: impl Into<String>) {
        self.name = name.into();
        self.dirty = true;
    }

    pub fn assign_camera(
        &mut self,
        position: u8,
        camera_id: Uuid,
        quality: StreamQuality,
    ) -> Result<(), ViewError> {
        if position >= self.layout.count() {
            return Err(CoreError::InvalidSlotPosition {
                position,
                layout: self.layout.count(),
            }
            .into());
        }
        self.slots.insert(
            position,
            ViewSlot {
                position,
                camera_id: Some(camera_id),
                quality,
            },
        );
        self.dirty = true;
        Ok(())
    }

    pub fn set_slot_quality(
        &mut self,
        position: u8,
        quality: StreamQuality,
    ) -> Result<(), ViewError> {
        if position >= self.layout.count() {
            return Err(CoreError::InvalidSlotPosition {
                position,
                layout: self.layout.count(),
            }
            .into());
        }
        if let Some(slot) = self.slots.get_mut(&position) {
            slot.quality = quality;
        } else {
            self.slots.insert(
                position,
                ViewSlot {
                    position,
                    camera_id: None,
                    quality,
                },
            );
        }
        self.dirty = true;
        Ok(())
    }

    pub fn clear_slot(&mut self, position: u8) -> Result<(), ViewError> {
        if position >= self.layout.count() {
            return Err(CoreError::InvalidSlotPosition {
                position,
                layout: self.layout.count(),
            }
            .into());
        }
        self.slots.remove(&position);
        self.dirty = true;
        Ok(())
    }

    pub fn swap_slots(&mut self, a: u8, b: u8) -> Result<(), ViewError> {
        let max = self.layout.count();
        if a >= max {
            return Err(CoreError::InvalidSlotPosition {
                position: a,
                layout: max,
            }
            .into());
        }
        if b >= max {
            return Err(CoreError::InvalidSlotPosition {
                position: b,
                layout: max,
            }
            .into());
        }
        if a == b {
            return Ok(());
        }
        let slot_a = self.slots.remove(&a);
        let slot_b = self.slots.remove(&b);
        if let Some(mut s) = slot_b {
            s.position = a;
            self.slots.insert(a, s);
        }
        if let Some(mut s) = slot_a {
            s.position = b;
            self.slots.insert(b, s);
        }
        self.dirty = true;
        Ok(())
    }

    /// Counts assigned cameras that would fall outside `target_layout`.
    pub fn cameras_outside_layout(&self, target_layout: GridLayout) -> usize {
        let limit = target_layout.count();
        self.slots
            .values()
            .filter(|s| s.position >= limit && s.camera_id.is_some())
            .count()
    }

    /// Resizes layout without auto-compacting cameras. Requires `confirm_drop == true` if cameras are out of bounds.
    pub fn resize_layout(
        &mut self,
        target_layout: GridLayout,
        confirm_drop: bool,
    ) -> Result<(), ViewError> {
        let dropped = self.cameras_outside_layout(target_layout);
        if dropped > 0 && !confirm_drop {
            return Err(ViewError::ShrinkConfirmationRequired {
                target_layout: target_layout.count(),
                dropped_count: dropped,
            });
        }
        let limit = target_layout.count();
        self.slots.retain(|&pos, _| pos < limit);
        self.layout = target_layout;
        self.dirty = true;
        Ok(())
    }

    pub fn slot_at(&self, position: u8) -> Option<&ViewSlot> {
        self.slots.get(&position)
    }

    pub fn to_view(&self) -> Result<View, ViewError> {
        let view = View {
            id: self.id,
            name: self.name.trim().to_string(),
            layout: self.layout,
            sort_order: self.sort_order,
            slots: self
                .slots
                .values()
                .filter(|s| s.camera_id.is_some() || s.quality != StreamQuality::Auto)
                .cloned()
                .collect(),
            created_at: String::new(),
            updated_at: String::new(),
        };
        view.validate()?;
        Ok(view)
    }
}

pub struct ViewManager {
    db: Arc<DbWorker>,
}

impl ViewManager {
    pub fn new(db: Arc<DbWorker>) -> Self {
        Self { db }
    }

    pub async fn list_views(&self) -> Result<Vec<View>, ViewError> {
        Ok(self
            .db
            .execute(|conn| repositories::list_views(conn))
            .await?)
    }

    pub async fn save_draft(&self, draft: &ViewDraft) -> Result<View, ViewError> {
        let view = draft.to_view()?;
        let view_id = view.id;
        self.db
            .execute(move |conn| repositories::save_view_transactional(conn, &view))
            .await?;
        tracing::info!(%view_id, "saved custom view");
        let views = self.list_views().await?;
        views
            .into_iter()
            .find(|v| v.id == view_id)
            .ok_or(ViewError::NotFound(view_id))
    }

    pub async fn duplicate_view(
        &self,
        source_id: Uuid,
        new_name: String,
    ) -> Result<View, ViewError> {
        let views = self.list_views().await?;
        let src = views
            .into_iter()
            .find(|v| v.id == source_id)
            .ok_or(ViewError::NotFound(source_id))?;

        let new_id = Uuid::new_v4();
        let dup = View {
            id: new_id,
            name: new_name.trim().to_string(),
            layout: src.layout,
            sort_order: src.sort_order + 1,
            slots: src.slots,
            created_at: String::new(),
            updated_at: String::new(),
        };
        dup.validate()?;

        self.db
            .execute(move |conn| repositories::save_view_transactional(conn, &dup))
            .await?;

        self.list_views()
            .await?
            .into_iter()
            .find(|v| v.id == new_id)
            .ok_or(ViewError::NotFound(new_id))
    }

    pub async fn delete_view(&self, view_id: Uuid) -> Result<bool, ViewError> {
        let deleted = self
            .db
            .execute(move |conn| repositories::delete_view_transactional(conn, view_id))
            .await?;
        tracing::info!(%view_id, deleted, "deleted custom view");
        Ok(deleted)
    }

    pub async fn get_settings(&self) -> Result<AppSettings, ViewError> {
        Ok(self
            .db
            .execute(|conn| repositories::get_app_settings(conn))
            .await?)
    }

    pub async fn set_startup_view(
        &self,
        startup_view_id: Option<Uuid>,
    ) -> Result<AppSettings, ViewError> {
        Ok(self
            .db
            .execute(move |conn| {
                let mut settings = repositories::get_app_settings(conn)?;
                settings.startup_view_id = startup_view_id;
                repositories::save_app_settings(conn, &settings)?;
                Ok(settings)
            })
            .await?)
    }

    pub async fn save_settings(&self, settings: AppSettings) -> Result<AppSettings, ViewError> {
        Ok(self
            .db
            .execute(move |conn| {
                repositories::save_app_settings(conn, &settings)?;
                Ok(settings)
            })
            .await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{DeviceUpsert, HttpScheme};
    use crate::providers::manual::ManualChannelSpec;
    use crate::security::crypto::DataEncryptionKey;
    use crate::storage::open_in_memory_and_migrate;
    use secrecy::SecretString;

    #[test]
    fn draft_shrink_requires_confirmation_and_swap_preserves_positions() {
        let cam_a = Uuid::new_v4();
        let cam_b = Uuid::new_v4();
        let mut draft = ViewDraft::new_empty("Yard", GridLayout::Nine, 0);
        draft
            .assign_camera(0, cam_a, StreamQuality::Auto)
            .expect("assign 0");
        draft
            .assign_camera(7, cam_b, StreamQuality::Main)
            .expect("assign 7");

        // Shrink to 4 without confirmation must fail and keep slot 7
        assert!(matches!(
            draft.resize_layout(GridLayout::Four, false),
            Err(ViewError::ShrinkConfirmationRequired {
                target_layout: 4,
                dropped_count: 1
            })
        ));
        assert_eq!(draft.layout, GridLayout::Nine);
        assert_eq!(draft.slot_at(7).and_then(|s| s.camera_id), Some(cam_b));

        // Swap 0 and 2 (empty) -> cam_a moves to 2, 0 becomes empty
        draft.swap_slots(0, 2).expect("swap");
        assert!(draft.slot_at(0).is_none());
        assert_eq!(draft.slot_at(2).and_then(|s| s.camera_id), Some(cam_a));

        // Confirm shrink to 4 -> drops slot 7, keeps slot 2
        draft
            .resize_layout(GridLayout::Four, true)
            .expect("confirm shrink");
        assert_eq!(draft.layout, GridLayout::Four);
        assert!(draft.slot_at(7).is_none());
        assert_eq!(draft.slot_at(2).and_then(|s| s.camera_id), Some(cam_a));
    }

    #[tokio::test]
    async fn duplicate_and_delete_default_view_clears_startup_setting() {
        let mut conn = open_in_memory_and_migrate().expect("mem db");
        let dek = DataEncryptionKey::generate();
        let dev_id = Uuid::new_v4();
        repositories::upsert_device(
            &mut conn,
            &DeviceUpsert {
                id: dev_id,
                name: "NVR".to_string(),
                host: "192.168.1.5".to_string(),
                http_scheme: HttpScheme::Http,
                http_port: 80,
                rtsp_port: 554,
                username: "admin".to_string(),
                password: Some(SecretString::from("pw".to_string())),
                enabled: true,
            },
            &dek,
        )
        .expect("upsert dev");
        let cam = repositories::upsert_manual_camera(
            &mut conn,
            dev_id,
            &ManualChannelSpec::validate("1", "Cam 1", Some("101"), Some("102")).expect("spec"),
        )
        .expect("cam");

        let db = Arc::new(DbWorker::start(conn));
        let mgr = ViewManager::new(db);

        let mut draft = ViewDraft::new_empty("Main 4", GridLayout::Four, 0);
        draft
            .assign_camera(2, cam.id, StreamQuality::Auto)
            .expect("assign");
        let saved = mgr.save_draft(&draft).await.expect("save");
        assert_eq!(saved.slots.len(), 1);
        assert_eq!(saved.slots[0].position, 2);

        let dup = mgr
            .duplicate_view(saved.id, "Copy 4".to_string())
            .await
            .expect("dup");
        assert_ne!(dup.id, saved.id);
        assert_eq!(dup.slots[0].position, 2);
        assert_eq!(dup.slots[0].camera_id, Some(cam.id));

        let settings = mgr
            .set_startup_view(Some(saved.id))
            .await
            .expect("set startup");
        assert_eq!(settings.startup_view_id, Some(saved.id));

        assert!(
            mgr.delete_view(saved.id)
                .await
                .expect("delete default view")
        );
        let after = mgr.get_settings().await.expect("get settings");
        assert_eq!(after.startup_view_id, None);
    }
}
