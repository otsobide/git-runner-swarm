use std::sync::Arc;

use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use swarm_application::{RunnerError, RunnerService};
use swarm_domain::{Forge, Runner, RunnerId};

use crate::dto::{
    CreateRunnerRequest, ForgeResponse, ImageResponse, ListQuery, LogsQuery, LogsResponse,
    RunnerResponse,
};
use crate::error::ApiError;
use crate::log_streams;

type Service = State<Arc<RunnerService>>;

/// The API, its endpoints relative to where it is mounted:
///
/// - `GET /health`: whether the panel is up and reaches its runtime.
/// - `GET /images`: the images runners can be created from.
/// - `GET /runners`: the runners, filtered by the query parameters
///   `forge`, `owner`, `repository`, `scope`, `status`, `label` and `q`.
/// - `POST /runners`: creates a runner and starts it.
/// - `GET /runners/{id}`, `DELETE /runners/{id}`: a runner, and deleting
///   it.
/// - `POST /runners/{id}/start`, `POST /runners/{id}/stop`.
/// - `GET /runners/{id}/logs`: the latest lines it logged, as many as the
///   query parameter `lines` says, 200 unless it is given.
/// - `GET /forges`: the forges runners can be made for, and whether the
///   panel has an account on each.
/// - `POST /images/{key}/pull`: has an image pulled, answering as the
///   pull begins.
/// - `GET /runners/{id}/logs/stream`: its log followed, as server-sent
///   events: the latest lines, as `lines` says, or those after where the
///   client got to (`after`, or the header `Last-Event-ID`), then each
///   line as it is logged.
/// - `GET /runners/{id}/logs/download`: its whole log, as a file.
///
/// Every runner answered carries what its forge says of it, when the
/// panel has an account there.
pub fn api(service: Arc<RunnerService>) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/images", get(images))
        .route("/runners", get(list).post(create))
        .route("/runners/{id}", get(show).delete(delete))
        .route("/runners/{id}/start", post(start))
        .route("/runners/{id}/stop", post(stop))
        .route("/runners/{id}/logs", get(logs))
        .route("/forges", get(forges))
        .route("/images/{key}/pull", post(pull_image))
        .route("/runners/{id}/logs/stream", get(log_streams::follow))
        .route("/runners/{id}/logs/download", get(log_streams::download))
        .fallback(no_such_endpoint)
        .with_state(service)
}

/// The panel is up when it can do its work, not when it merely answers:
/// without the runtime its runners run on, it manages nothing.
async fn health(State(service): Service) -> Result<Json<Value>, ApiError> {
    service.health().await?;
    Ok(Json(json!({ "status": "ok" })))
}

async fn images(State(service): Service) -> Result<Json<Vec<ImageResponse>>, ApiError> {
    let images = service.image_states().await?;
    Ok(Json(images.iter().map(ImageResponse::from).collect()))
}

async fn list(
    State(service): Service,
    query: Result<Query<ListQuery>, QueryRejection>,
) -> Result<Json<Vec<RunnerResponse>>, ApiError> {
    let Query(query) = query.map_err(|rejection| ApiError::Malformed(rejection.body_text()))?;
    let runners = service.list(&query.into_filter()?).await?;
    let views = service.forge_views(&runners).await;
    Ok(Json(
        runners
            .iter()
            .map(|runner| {
                RunnerResponse::from(runner).seen_by_its_forge(views.get(&runner.id()).copied())
            })
            .collect(),
    ))
}

async fn create(
    State(service): Service,
    body: Result<Json<CreateRunnerRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let Json(request) = body.map_err(|rejection| ApiError::Malformed(rejection.body_text()))?;
    if let Some(contradiction) = request.contradiction() {
        return Err(ApiError::Malformed(contradiction));
    }
    let runner = service.create(request.into_command()?).await?;
    let location = format!("/api/runners/{}", runner.id());
    Ok((
        StatusCode::CREATED,
        [(header::LOCATION, location)],
        Json(answered(&service, &runner).await),
    ))
}

async fn show(
    State(service): Service,
    Path(id): Path<String>,
) -> Result<Json<RunnerResponse>, ApiError> {
    let runner = service.get(runner_id(&id)?).await?;
    Ok(Json(answered(&service, &runner).await))
}

async fn start(
    State(service): Service,
    Path(id): Path<String>,
) -> Result<Json<RunnerResponse>, ApiError> {
    let runner = service.start(runner_id(&id)?).await?;
    Ok(Json(answered(&service, &runner).await))
}

async fn stop(
    State(service): Service,
    Path(id): Path<String>,
) -> Result<Json<RunnerResponse>, ApiError> {
    let runner = service.stop(runner_id(&id)?).await?;
    Ok(Json(answered(&service, &runner).await))
}

async fn delete(State(service): Service, Path(id): Path<String>) -> Result<StatusCode, ApiError> {
    service.delete(runner_id(&id)?).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn logs(
    State(service): Service,
    Path(id): Path<String>,
    query: Result<Query<LogsQuery>, QueryRejection>,
) -> Result<Json<LogsResponse>, ApiError> {
    let Query(query) = query.map_err(|rejection| ApiError::Malformed(rejection.body_text()))?;
    let lines = service.logs(runner_id(&id)?, query.into_tail()?).await?;
    Ok(Json(LogsResponse::from(lines.as_slice())))
}

async fn forges(State(service): Service) -> Json<Vec<ForgeResponse>> {
    Json(
        Forge::ALL
            .into_iter()
            .map(|forge| ForgeResponse {
                forge: forge.as_str(),
                account: service.has_account(forge),
            })
            .collect(),
    )
}

/// A runner as it is answered: as its runtime has it, with what its forge
/// says of it.
async fn answered(service: &RunnerService, runner: &Runner) -> RunnerResponse {
    RunnerResponse::from(runner).seen_by_its_forge(service.forge_view(runner).await)
}

/// Has an image pulled, and answers as the pull begins. The pull goes on
/// in a task of its own: it takes minutes, and whoever asked for it may
/// be gone by its end, a browser closed or a proxy tired of waiting,
/// which must not stop it.
async fn pull_image(
    State(service): Service,
    Path(key): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let (image, pull) = service
        .pull_image(&key)
        .await
        .map_err(|error| match error {
            RunnerError::UnknownImage(key) => ApiError::NoSuchImage(key),
            error => ApiError::from(error),
        })?;
    if let Some(pull) = pull {
        tokio::spawn(async move {
            let image = pull.image().clone();
            tracing::info!(%image, "pulling the image");
            match pull.await {
                Ok(()) => tracing::info!(%image, "pulled the image"),
                Err(error) => tracing::warn!("{error}"),
            }
        });
    }
    Ok((StatusCode::ACCEPTED, Json(ImageResponse::from(&image))))
}

async fn no_such_endpoint() -> ApiError {
    ApiError::NoSuchEndpoint
}

/// The id a path names. One that is not even shaped like an id names no
/// runner, which is what is answered.
pub(crate) fn runner_id(id: &str) -> Result<RunnerId, ApiError> {
    id.parse()
        .map_err(|_| ApiError::NoSuchRunner(id.to_owned()))
}
