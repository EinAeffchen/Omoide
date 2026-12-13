//! XMP sidecars against the database: `import_sidecar`, `sync_sidecar`
//! and `link_derivatives` from `app/xmp.py` (the file side is
//! `omoide_media::xmp`).

use crate::processor::Context;
use crate::session::Session;
use omoide_db::repo::scan as scan_repo;
use omoide_db::repo::tagging as tag_repo;
use omoide_db::repo::xmp::{self as xmp_repo, XmpImport, XmpLocation};
use omoide_media::pyfmt::py_json_dumps;
use omoide_media::xmp::{self, DerivativeMedia, XmpExif, XmpMedia, export_sidecar};
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::path::Path;

#[derive(Debug, thiserror::Error)]
pub enum SidecarError {
    #[error("{0}")]
    Db(#[from] sqlx::Error),
    #[error("{0}")]
    Xmp(String),
}

/// A stored `xmp_state` (JSON text) as the dict Python loads; anything
/// but an object counts as none.
pub fn parse_state(text: Option<&str>) -> Option<Map<String, Value>> {
    match serde_json::from_str::<Value>(text?).ok()? {
        Value::Object(m) => Some(m),
        _ => None,
    }
}

/// The media's XMP fields, tags and location; `None` when it is gone.
pub fn load_xmp_media(s: &mut Session, media_id: i64) -> Result<Option<XmpMedia>, SidecarError> {
    let loaded = s.run(move |c| {
        Box::pin(async move {
            let Some(fields) = tag_repo::sidecar_fields(&mut *c, media_id).await? else {
                return Ok(None);
            };
            let tags = tag_repo::tag_names_of_media(c, media_id).await?;
            Ok(Some((fields, tags)))
        })
    })?;
    Ok(loaded.map(|(fields, tags)| XmpMedia {
        xmp_state: parse_state(fields.xmp_state.as_deref()),
        path: fields.path,
        rating: fields.rating,
        is_favorite: fields.is_favorite,
        label: fields.label,
        title: fields.title,
        description: fields.description,
        tags,
        exif: fields.exif.map(
            |(lat, lon, city, country, location_set_manually, extracted)| XmpExif {
                lat,
                lon,
                city,
                country,
                location_set_manually,
                extracted,
            },
        ),
    }))
}

/// `import_sidecar(session, media)` with the changes written in one
/// transaction (Python's savepoint). `Ok(false)` without a sidecar or a
/// change; an error leaves the media untouched.
pub fn import_sidecar(s: &mut Session, media_id: i64) -> Result<bool, SidecarError> {
    let Some(before) = load_xmp_media(s, media_id)? else {
        return Ok(false);
    };
    let mut after = before.clone();
    if !xmp::import_sidecar(&mut after).map_err(|e| SidecarError::Xmp(e.to_string()))? {
        return Ok(false);
    }
    let old: HashSet<&String> = before.tags.iter().collect();
    let new: HashSet<&String> = after.tags.iter().collect();
    let imp = XmpImport {
        rating: after.rating,
        is_favorite: after.is_favorite,
        label: after.label.clone(),
        title: after.title.clone(),
        description: after.description.clone(),
        xmp_state: py_json_dumps(&Value::Object(after.xmp_state.clone().unwrap_or_default())),
        removed_tags: before
            .tags
            .iter()
            .filter(|t| !new.contains(t))
            .cloned()
            .collect(),
        added_tags: after
            .tags
            .iter()
            .filter(|t| !old.contains(t))
            .cloned()
            .collect(),
        location: after
            .exif
            .as_ref()
            .filter(|e| Some(*e) != before.exif.as_ref())
            .map(|e| XmpLocation {
                lat: e.lat,
                lon: e.lon,
                city: e.city.clone(),
                country: e.country.clone(),
                location_set_manually: e.location_set_manually,
            }),
    };
    s.tx(move |c| Box::pin(async move { xmp_repo::apply_import(c, media_id, &imp).await }))?;
    Ok(true)
}

/// `sync_sidecar`: automatic sidecar writes are opt-in.
pub fn sync_sidecar(ctx: &Context, s: &mut Session, media_id: i64) -> Result<(), SidecarError> {
    sync_sidecar_with(ctx, s, media_id, true)
}

pub fn sync_scanned_sidecar(
    ctx: &Context,
    s: &mut Session,
    media_id: i64,
) -> Result<(), SidecarError> {
    sync_sidecar_with(ctx, s, media_id, false)
}

fn sync_sidecar_with(
    ctx: &Context,
    s: &mut Session,
    media_id: i64,
    recreate_removed: bool,
) -> Result<(), SidecarError> {
    if !ctx.settings.general.write_xmp_sidecars {
        return Ok(());
    }
    export_media_sidecar_with(ctx, s, media_id, recreate_removed).map_err(|e| match e {
        ExportError::Db(e) => SidecarError::Db(e),
        ExportError::Xmp(e) => SidecarError::Xmp(e.to_string()),
    })
}

/// Why [`export_media_sidecar`] failed.
#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error("{0}")]
    Db(#[from] sqlx::Error),
    /// The file side, as `omoide_media::xmp` reports it (the API answers
    /// `Permission` with 403, `Value`/`Io` with 400).
    #[error("{0}")]
    Xmp(#[from] xmp::XmpError),
}

impl From<SidecarError> for ExportError {
    fn from(e: SidecarError) -> ExportError {
        match e {
            SidecarError::Db(e) => ExportError::Db(e),
            SidecarError::Xmp(m) => ExportError::Xmp(xmp::XmpError::Value(m)),
        }
    }
}

/// `export_sidecar(session, media)` with the database side: writes the
/// sidecar now (the on-demand export ignores `write_xmp_sidecars`) and
/// stores the new `xmp_state`. Nothing happens for a missing media.
pub fn export_media_sidecar(
    ctx: &Context,
    s: &mut Session,
    media_id: i64,
) -> Result<(), ExportError> {
    export_media_sidecar_with(ctx, s, media_id, true)
}

fn export_media_sidecar_with(
    ctx: &Context,
    s: &mut Session,
    media_id: i64,
    recreate_removed: bool,
) -> Result<(), ExportError> {
    let Some(mut media) = load_xmp_media(s, media_id)? else {
        return Ok(());
    };
    if !recreate_removed
        && media.xmp_state.as_ref().is_some_and(|state| {
            state.get("sidecar_removed").and_then(Value::as_bool) == Some(true)
        })
    {
        return Ok(());
    }
    let people = s.run(move |c| {
        Box::pin(async move { tag_repo::person_names_of_media(c, media_id).await })
    })?;
    let state = media.xmp_state.clone();
    let general = &ctx.settings.general;
    let ensure = |p: &Path| {
        general
            .ensure_media_path_writable(p)
            .map_err(|e| e.to_string())
    };
    export_sidecar(&mut media, &people, &ensure)?;
    if media.xmp_state != state
        && let Some(state) = media.xmp_state
    {
        let text = py_json_dumps(&Value::Object(state));
        s.run(move |c| Box::pin(async move { tag_repo::set_xmp_state(c, media_id, &text).await }))?;
    }
    Ok(())
}

/// `link_derivatives(session)`: links photos to their RAW original and
/// takes linked photos out of the duplicate groups, in one transaction.
pub fn link_derivatives(s: &mut Session) -> Result<(), SidecarError> {
    s.tx(|c| {
        Box::pin(async move {
            let rows = scan_repo::derivative_rows(&mut *c).await?;
            let items: Vec<DerivativeMedia> = rows
                .into_iter()
                .map(|r| DerivativeMedia {
                    xmp_state: parse_state(r.xmp_state.as_deref()),
                    id: r.id,
                    path: r.path,
                    is_video: r.is_video,
                    derived_from_id: r.derived_from_id,
                })
                .collect();
            for link in xmp::link_derivatives(&items) {
                if link.changed {
                    scan_repo::set_derived_from(&mut *c, link.media_id, link.derived_from_id)
                        .await?;
                }
                if link.derived_from_id.is_some() {
                    scan_repo::delete_duplicate_entries(&mut *c, link.media_id).await?;
                }
            }
            Ok(())
        })
    })?;
    Ok(())
}
