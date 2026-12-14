//! CLIP model selection and explicit recovery of pre-registry vectors.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use omoide_config::ClipModel;
use omoide_db::clip_index;
use omoide_db::repo::tasks;
use omoide_tasks::clip_build;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::{ApiError, ApiResult};
use crate::launch::{TaskLaunch, enqueue, skip_in_contract, spawn_job};
use crate::state::AppState;

fn deployment_override(state: &AppState) -> Option<ClipModel> {
    state
        .env
        .overrides
        .iter()
        .any(|(key, _)| key.eq_ignore_ascii_case("OMOIDE_AI__CLIP_MODEL"))
        .then(|| state.settings().ai.clip_model)
}

fn conflict(message: &str) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, message)
}

pub async fn status(State(state): State<Arc<AppState>>) -> ApiResult<Json<Value>> {
    let _profile = state.profile_gate.read().await;
    let settings = state.settings();
    let mut c = state.pool().begin().await?;
    let selection = clip_index::selection(&mut c)
        .await?
        .ok_or_else(|| conflict("CLIP switching is unavailable in compatibility mode."))?;
    let indexes = clip_index::registered(&mut c).await?;
    let legacy = if selection.legacy_resolved {
        None
    } else {
        Some(clip_index::inventory(&mut c).await?)
    };
    let pending = match (selection.pending_id, selection.task_id.as_deref()) {
        (Some(id), Some(task)) => {
            let index = clip_index::lookup(&mut c, id).await?;
            let task = tasks::get(&mut c, task).await?;
            task.map(|task| json!({"id": task.id, "model": index.model, "status": task.status}))
        }
        _ => None,
    };
    let (media, scenes): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM media WHERE missing_since IS NULL AND processing_error IS NULL),
                (SELECT count(*) FROM scene s JOIN media m ON m.id=s.media_id
                 WHERE m.missing_since IS NULL AND m.processing_error IS NULL)"
    ).fetch_one(&mut *c).await?;
    let model_dir = settings.general.models_dir();
    let mut models = Vec::new();
    for model in ClipModel::ALL {
        let index = indexes.iter().find(|idx| idx.model == model);
        let coverage = match index {
            Some(index) => Some(clip_index::build_counts(&mut c, *index).await?.1),
            None => None,
        };
        let cached = omoide_ml::clip::index_model_cached(model, &model_dir);
        // Total payload of the selected FP32 artifacts at each pinned revision.
        let download = match model {
            ClipModel::RobertaBaseVitB32 => 1_487_037_116i64,
            ClipModel::VitB32 => 610_837_857,
            ClipModel::VitL14 => 1_716_410_672,
            ClipModel::RobertaLargeVitH14 => 4_795_235_072,
        };
        models.push(json!({
            "model": model, "dimension": model.embedding_size(), "cached": cached,
            "retained": index.is_some_and(|i| Some(i.id()) != selection.active_id),
            "coverage": coverage, "download_bytes": if cached { 0 } else { download },
            "vector_bytes": (media + scenes).saturating_mul(model.embedding_size() as i64 * 4),
            "can_adopt": legacy.as_ref().is_some_and(|legacy| !legacy.is_empty() && legacy.matches(model)),
        }));
    }
    Ok(Json(json!({
        "profile": settings.general.data_dir,
        "active": indexes.iter().find(|idx| Some(idx.id()) == selection.active_id).map(|idx| idx.model),
        "pending": pending,
        "legacy": legacy.map(|legacy| {
            let suggested = legacy.suggest(settings.ai.clip_model)
                .map(|(model, reason)| json!({"model": model, "reason": reason.as_str()}));
            json!({"media_count": legacy.media_count, "scene_count": legacy.scene_count,
                "media_dimension": legacy.media_dimension, "scene_dimension": legacy.scene_dimension,
                "suggested": suggested})
        }),
        "models": models,
        "deployment_override": deployment_override(&state),
        "freed_pages": selection.freed_pages,
    })))
}

#[derive(Deserialize)]
pub struct SwitchRequest {
    model: ClipModel,
    profile: std::path::PathBuf,
    confirmed: bool,
    #[serde(default)]
    identify_legacy: bool,
    #[serde(default)]
    free_previous: bool,
}

pub async fn switch(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(request): Json<SwitchRequest>,
) -> ApiResult<Json<Value>> {
    let _update = super::config::begin_profile_update(&state).await?;
    if !request.confirmed {
        return Err(ApiError::bad_request(
            "Confirm the CLIP index change first.",
        ));
    }
    if request.profile != state.settings().general.data_dir {
        return Err(conflict(
            "The active profile changed. Reopen Configuration → AI before switching.",
        ));
    }
    if deployment_override(&state).is_some_and(|model| model != request.model) {
        return Err(conflict(
            "OMOIDE_AI__CLIP_MODEL controls the available model for this deployment.",
        ));
    }
    let pool = state.pool();
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let selection = clip_index::selection(&mut tx)
        .await?
        .ok_or_else(|| conflict("CLIP switching is unavailable in compatibility mode."))?;
    if let Some(id) = selection.task_id.as_deref()
        && tasks::status(&mut tx, id).await?.as_deref() == Some(tasks::status::PAUSED)
    {
        return Err(conflict(
            "Resume or cancel the paused CLIP build in Activity first.",
        ));
    }
    omoide_db::repo::processor_runs::ensure(&mut tx).await?;
    if clip_index::has_paused_consumers(&mut tx).await? {
        return Err(conflict(
            "Resume or cancel paused embedding or tagging jobs in Activity first.",
        ));
    }
    if request.identify_legacy {
        if selection.legacy_resolved || selection.active_id.is_some() {
            return Err(conflict("Legacy CLIP recovery has already been resolved."));
        }
        let inventory = clip_index::inventory(&mut tx).await?;
        if inventory.is_empty() || !inventory.matches(request.model) {
            return Err(conflict(
                "The recorded legacy vector dimensions do not match that model.",
            ));
        }
        let index = clip_index::adopt(&mut tx, request.model).await?;
        sqlx::query(
            "UPDATE clip_selection SET active_id=?, legacy_resolved=1,
                     pending_id=NULL, task_id=NULL, generation=generation+1, legacy_owner=?",
        )
        .bind(index.id())
        .bind(index.id())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        return Ok(Json(json!({"active": request.model})));
    }
    if let Some(active_id) = selection.active_id
        && clip_index::lookup(&mut tx, active_id).await?.model == request.model
    {
        return Ok(Json(json!({"active": request.model})));
    }
    let target = clip_index::ensure(&mut tx, request.model).await?;
    let args = json!({"index": target.id(), "model": target.model, "free_previous": request.free_previous});
    let (row, _) = enqueue(
        &mut tx,
        TaskLaunch::new(clip_build::TASK_TYPE).with_arguments(args),
    )
    .await?;
    sqlx::query("UPDATE clip_selection SET pending_id=?,task_id=?,free_previous=?")
        .bind(target.id())
        .bind(&row.id)
        .bind(request.free_previous)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    if !skip_in_contract(&state, &headers) {
        spawn_job(&state, pool, row.id.clone(), Box::new(clip_build::run));
    }
    Ok(Json(json!({"task_id": row.id})))
}
