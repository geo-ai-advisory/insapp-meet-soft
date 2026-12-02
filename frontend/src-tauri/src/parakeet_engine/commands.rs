use crate::parakeet_engine::{ModelInfo, ModelStatus, ParakeetEngine, DownloadProgress};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::Arc;
use tauri::{command, Emitter, AppHandle, Manager, Runtime};

// Global parakeet engine
pub static PARAKEET_ENGINE: Mutex<Option<Arc<ParakeetEngine>>> = Mutex::new(None);

// Global models directory path (set during app initialization)
static MODELS_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Initialize the models directory path using app_data_dir
/// This should be called during app setup before parakeet_init
pub fn set_models_directory<R: Runtime>(app: &AppHandle<R>) {
    let app_data_dir = app.path().app_data_dir()
        .expect("Failed to get app data dir");

    let models_dir = app_data_dir.join("models");

    // Create directory if it doesn't exist
    if !models_dir.exists() {
        if let Err(e) = std::fs::create_dir_all(&models_dir) {
            log::error!("Failed to create models directory: {}", e);
            return;
        }
    }

    log::info!("Parakeet models directory set to: {}", models_dir.display());

    let mut guard = MODELS_DIR.lock().unwrap();
    *guard = Some(models_dir);
}

/// Get the configured models directory
/// Для оффлайн-проверок вне Tauri (examples): задать папку моделей напрямую.
pub fn set_models_directory_for_tests(dir: PathBuf) {
    *MODELS_DIR.lock().unwrap() = Some(dir);
}

pub fn get_models_directory() -> Option<PathBuf> {
    MODELS_DIR.lock().unwrap().clone()
}

#[command]
pub async fn parakeet_init() -> Result<(), String> {
    let mut guard = PARAKEET_ENGINE.lock().unwrap();
    if guard.is_some() {
        return Ok(());
    }

    let models_dir = get_models_directory();
    let engine = ParakeetEngine::new_with_models_dir(models_dir)
        .map_err(|e| format!("Failed to initialize Parakeet engine: {}", e))?;
    *guard = Some(Arc::new(engine));
    Ok(())
}

#[command]
pub async fn parakeet_get_available_models() -> Result<Vec<ModelInfo>, String> {
    let engine = {
        let guard = PARAKEET_ENGINE.lock().unwrap();
        guard.as_ref().cloned()
    };

    if let Some(engine) = engine {
        engine
            .discover_models()
            .await
            .map_err(|e| format!("Failed to discover Parakeet models: {}", e))
    } else {
        Err("Parakeet engine not initialized".to_string())
    }
}

#[command]
pub async fn parakeet_load_model<R: Runtime>(
    app_handle: AppHandle<R>,
    model_name: String
) -> Result<(), String> {
    let engine = {
        let guard = PARAKEET_ENGINE.lock().unwrap();
        guard.as_ref().cloned()
    };

    if let Some(engine) = engine {
        // Emit model loading started event
        if let Err(e) = app_handle.emit(
            "parakeet-model-loading-started",
            serde_json::json!({
                "modelName": model_name
            }),
        ) {
            log::error!("Failed to emit parakeet-model-loading-started event: {}", e);
        }

        let result = engine
            .load_model(&model_name)
            .await
            .map_err(|e| format!("Failed to load Parakeet model: {}", e));

        // Emit model loading completed/failed event
        if result.is_ok() {
            if let Err(e) = app_handle.emit(
                "parakeet-model-loading-completed",
                serde_json::json!({
                    "modelName": model_name
                }),
            ) {
                log::error!("Failed to emit parakeet-model-loading-completed event: {}", e);
            }
        } else if let Err(ref error) = result {
            if let Err(e) = app_handle.emit(
                "parakeet-model-loading-failed",
                serde_json::json!({
                    "modelName": model_name,
                    "error": error
                }),
            ) {
                log::error!("Failed to emit parakeet-model-loading-failed event: {}", e);
            }
        }

        result
    } else {
        Err("Parakeet engine not initialized".to_string())
    }
}

#[command]
pub async fn parakeet_get_current_model() -> Result<Option<String>, String> {
    let engine = {
        let guard = PARAKEET_ENGINE.lock().unwrap();
        guard.as_ref().cloned()
    };

    if let Some(engine) = engine {
        Ok(engine.get_current_model().await)
    } else {
        Err("Parakeet engine not initialized".to_string())
    }
}

#[command]
pub async fn parakeet_is_model_loaded() -> Result<bool, String> {
    let engine = {
        let guard = PARAKEET_ENGINE.lock().unwrap();
        guard.as_ref().cloned()
    };

    if let Some(engine) = engine {
        Ok(engine.is_model_loaded().await)
    } else {
        Err("Parakeet engine not initialized".to_string())
    }
}

#[command]
pub async fn parakeet_has_available_models() -> Result<bool, String> {
    let engine = {
        let guard = PARAKEET_ENGINE.lock().unwrap();
        guard.as_ref().cloned()
    };

    if let Some(engine) = engine {
        let models = engine
            .discover_models()
            .await
            .map_err(|e| format!("Failed to discover Parakeet models: {}", e))?;

        // Check if at least one model is available
        let available_models: Vec<_> = models
            .iter()
            .filter(|model| matches!(model.status, crate::parakeet_engine::ModelStatus::Available))
            .collect();

        Ok(!available_models.is_empty())
    } else {
        Ok(false)
    }
}

#[command]
pub async fn parakeet_validate_model_ready() -> Result<String, String> {
    let engine = {
        let guard = PARAKEET_ENGINE.lock().unwrap();
        guard.as_ref().cloned()
    };

    if let Some(engine) = engine {
        // Check if a model is currently loaded
        if engine.is_model_loaded().await {
            if let Some(current_model) = engine.get_current_model().await {
                return Ok(current_model);
            }
        }

        // No model loaded, check if any models are available to load
        let models = engine
            .discover_models()
            .await
            .map_err(|e| format!("Failed to discover Parakeet models: {}", e))?;

        let available_models: Vec<_> = models
            .iter()
            .filter(|model| matches!(model.status, crate::parakeet_engine::ModelStatus::Available))
            .collect();

        if available_models.is_empty() {
            return Err(
                "No Parakeet models are available. Please download a model to enable fast transcription."
                    .to_string(),
            );
        }

        // Try to load the first available model (prefer int8 for speed)
        let first_model = available_models.iter()
            .find(|m| m.quantization == crate::parakeet_engine::QuantizationType::Int8)
            .or_else(|| available_models.first())
            .unwrap();

        engine
            .load_model(&first_model.name)
            .await
            .map_err(|e| format!("Failed to load Parakeet model {}: {}", first_model.name, e))?;

        Ok(first_model.name.clone())
    } else {
        Err("Parakeet engine not initialized".to_string())
    }
}

/// Internal version of parakeet_validate_model_ready that respects user's transcript config
/// This matches whisper_validate_model_ready_with_config for consistency
pub async fn parakeet_validate_model_ready_with_config<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> Result<String, String> {
    let engine = {
        let guard = PARAKEET_ENGINE.lock().unwrap();
        guard.as_ref().cloned()
    };

    if let Some(engine) = engine {
        // Check if a model is currently loaded
        if engine.is_model_loaded().await {
            if let Some(current_model) = engine.get_current_model().await {
                log::info!("Parakeet model already loaded: {}", current_model);
                return Ok(current_model);
            }
        }

        // No model loaded - try to load user's configured model from transcript config
        let model_to_load = match crate::api::api::api_get_transcript_config(
            app.clone(),
            app.state(),
            None,
        )
        .await
        {
            Ok(Some(config)) => {
                log::info!(
                    "Got transcript config from API - provider: {}, model: {}",
                    config.provider,
                    config.model
                );
                if config.provider == "parakeet" && !config.model.is_empty() {
                    log::info!("Using user's configured Parakeet model: {}", config.model);
                    Some(config.model)
                } else {
                    log::info!(
                        "API config uses non-Parakeet provider ({}) or empty model, will auto-select",
                        config.provider
                    );
                    None
                }
            }
            Ok(None) => {
                log::info!("No transcript config found in API, will auto-select Parakeet model");
                None
            }
            Err(e) => {
                log::warn!(
                    "Failed to get transcript config from API: {}, will auto-select Parakeet model",
                    e
                );
                None
            }
        };

        // Check available models
        let models = engine
            .discover_models()
            .await
            .map_err(|e| format!("Failed to discover Parakeet models: {}", e))?;

        let available_models: Vec<_> = models
            .iter()
            .filter(|model| matches!(model.status, crate::parakeet_engine::ModelStatus::Available))
            .collect();

        if available_models.is_empty() {
            return Err(
                "No Parakeet models are available. Please download a model to enable fast transcription."
                    .to_string(),
            );
        }

        // Try to load user's configured model if specified
        let model_name = if let Some(configured_model) = model_to_load {
            // Check if configured model is available
            if available_models.iter().any(|m| m.name == configured_model) {
                log::info!("Loading user's configured Parakeet model: {}", configured_model);
                configured_model
            } else {
                log::warn!(
                    "Configured Parakeet model '{}' not found, falling back to first available int8 model",
                    configured_model
                );
                // Prefer int8 quantization for best speed/quality tradeoff
                available_models
                    .iter()
                    .find(|m| m.quantization == crate::parakeet_engine::QuantizationType::Int8)
                    .or_else(|| available_models.first())
                    .unwrap()
                    .name
                    .clone()
            }
        } else {
            // No configured model, prefer int8 for best speed/quality balance
            log::info!("No configured model, loading first available int8 Parakeet model");
            available_models
                .iter()
                .find(|m| m.quantization == crate::parakeet_engine::QuantizationType::Int8)
                .or_else(|| available_models.first())
                .unwrap()
                .name
                .clone()
        };

        engine
            .load_model(&model_name)
            .await
            .map_err(|e| format!("Failed to load Parakeet model {}: {}", model_name, e))?;

        Ok(model_name)
    } else {
        Err("Parakeet engine not initialized".to_string())
    }
}

#[command]
pub async fn parakeet_transcribe_audio(audio_data: Vec<f32>) -> Result<String, String> {
    let engine = {
        let guard = PARAKEET_ENGINE.lock().unwrap();
        guard.as_ref().cloned()
    };

    if let Some(engine) = engine {
        engine
            .transcribe_audio(audio_data)
            .await
            .map_err(|e| format!("Parakeet transcription failed: {}", e))
    } else {
        Err("Parakeet engine not initialized".to_string())
    }
}

#[command]
pub async fn parakeet_get_models_directory() -> Result<String, String> {
    let engine = {
        let guard = PARAKEET_ENGINE.lock().unwrap();
        guard.as_ref().cloned()
    };

    if let Some(engine) = engine {
        let path = engine.get_models_directory().await;
        Ok(path.to_string_lossy().to_string())
    } else {
        Err("Parakeet engine not initialized".to_string())
    }
}

#[command]
pub async fn parakeet_download_model<R: Runtime>(
    app_handle: AppHandle<R>,
    model_name: String,
) -> Result<(), String> {
    let engine = {
        let guard = PARAKEET_ENGINE.lock().unwrap();
        guard.as_ref().cloned()
    };

    if let Some(engine) = engine {
        // Create progress callback that emits detailed events
        let app_handle_clone = app_handle.clone();
        let model_name_clone = model_name.clone();

        let progress_callback = Box::new(move |progress: DownloadProgress| {
            log::info!(
                "Parakeet download progress for {}: {:.1} MB / {:.1} MB ({:.1} MB/s) - {}%",
                model_name_clone, progress.downloaded_mb, progress.total_mb,
                progress.speed_mbps, progress.percent
            );

            // Emit download progress event with detailed info
            if let Err(e) = app_handle_clone.emit(
                "parakeet-model-download-progress",
                serde_json::json!({
                    "modelName": model_name_clone,
                    "progress": progress.percent,
                    "downloaded_bytes": progress.downloaded_bytes,
                    "total_bytes": progress.total_bytes,
                    "downloaded_mb": progress.downloaded_mb,
                    "total_mb": progress.total_mb,
                    "speed_mbps": progress.speed_mbps,
                    "status": if progress.percent == 100 { "completed" } else { "downloading" }
                }),
            ) {
                log::error!("Failed to emit parakeet download progress event: {}", e);
            }
        });

        // Ensure models are discovered before downloading
        // This populates available_models so we don't get "Model not found" error
        if let Err(e) = engine.discover_models().await {
            log::warn!("Failed to discover models before download: {}", e);
            // Continue anyway, maybe it will work if the model is already known
        }

        let result = engine
            .download_model_detailed(&model_name, Some(progress_callback))
            .await;

        match result {
            Ok(()) => {
                // Emit completion event
                if let Err(e) = app_handle.emit(
                    "parakeet-model-download-complete",
                    serde_json::json!({
                        "modelName": model_name
                    }),
                ) {
                    log::error!("Failed to emit parakeet download complete event: {}", e);
                }

                // Update tray menu to reflect model is now available
                log::info!("Parakeet model download complete - updating tray menu");
                crate::tray::update_tray_menu(&app_handle);

                Ok(())
            }
            Err(e) => {
                // Emit error event
                if let Err(emit_e) = app_handle.emit(
                    "parakeet-model-download-error",
                    serde_json::json!({
                        "modelName": model_name,
                        "error": e.to_string()
                    }),
                ) {
                    log::error!("Failed to emit parakeet download error event: {}", emit_e);
                }
                Err(format!("Failed to download Parakeet model: {}", e))
            }
        }
    } else {
        Err("Parakeet engine not initialized".to_string())
    }
}

#[command]
pub async fn parakeet_cancel_download<R: Runtime>(
    app_handle: AppHandle<R>,
    model_name: String,
) -> Result<(), String> {
    let engine = {
        let guard = PARAKEET_ENGINE.lock().unwrap();
        guard.as_ref().cloned()
    };

    if let Some(engine) = engine {
        engine
            .cancel_download(&model_name)
            .await
            .map_err(|e| format!("Failed to cancel Parakeet download: {}", e))?;

        // Emit cancellation event to update UI (global toast and component state)
        let _ = app_handle.emit(
            "parakeet-model-download-progress",
            serde_json::json!({
                "modelName": model_name,
                "progress": 0,
                "status": "cancelled"
            }),
        );

        log::info!("Parakeet download cancelled: {}", model_name);
        Ok(())
    } else {
        Err("Parakeet engine not initialized".to_string())
    }
}

#[command]
pub async fn parakeet_retry_download<R: Runtime>(
    app_handle: AppHandle<R>,
    model_name: String,
) -> Result<(), String> {
    log::info!("Retrying download for: {}", model_name);

    let engine = {
        let guard = PARAKEET_ENGINE.lock().unwrap();
        guard.as_ref().cloned()
    };

    if let Some(engine) = engine {
        // DEFENSIVE: Ensure clean state before retry
        // This handles any edge cases where error handler didn't complete
        {
            let mut active = engine.active_downloads.write().await;
            if active.contains(&model_name) {
                log::warn!("Retry: Model {} was still in active downloads, removing", model_name);
                active.remove(&model_name);
            }
        }

        // DEFENSIVE: Force model status to Missing to allow fresh download
        {
            let mut models = engine.available_models.write().await;
            if let Some(model) = models.get_mut(&model_name) {
                log::info!("Retry: Resetting model {} status from {:?} to Missing", model_name, model.status);
                model.status = ModelStatus::Missing;
            }
        }

        // Rediscover models to refresh state based on disk files
        let _ = engine.discover_models().await;

        // Call regular download (emits events)
        parakeet_download_model(app_handle, model_name).await
    } else {
        Err("Parakeet engine not initialized".to_string())
    }
}

#[command]
pub async fn parakeet_delete_corrupted_model(model_name: String) -> Result<String, String> {
    let engine = {
        let guard = PARAKEET_ENGINE.lock().unwrap();
        guard.as_ref().cloned()
    };

    if let Some(engine) = engine {
        engine
            .delete_model(&model_name)
            .await
            .map_err(|e| format!("Failed to delete Parakeet model: {}", e))
    } else {
        Err("Parakeet engine not initialized".to_string())
    }
}

/// Open the Parakeet models folder in the system file explorer
#[command]
pub async fn open_parakeet_models_folder() -> Result<(), String> {
    let models_dir = get_models_directory()
        .ok_or_else(|| "Parakeet models directory not initialized".to_string())?
        .join("parakeet");

    // Ensure directory exists before trying to open it
    if !models_dir.exists() {
        std::fs::create_dir_all(&models_dir)
            .map_err(|e| format!("Failed to create directory: {}", e))?;
    }

    let folder_path = models_dir.to_string_lossy().to_string();

    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer")
            .arg(&folder_path)
            .spawn()
            .map_err(|e| format!("Failed to open folder: {}", e))?;
    }

    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&folder_path)
            .spawn()
            .map_err(|e| format!("Failed to open folder: {}", e))?;
    }

    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open")
            .arg(&folder_path)
            .spawn()
            .map_err(|e| format!("Failed to open folder: {}", e))?;
    }

    log::info!("Opened Parakeet models folder: {}", folder_path);
    Ok(())
}

/// Что делать при запуске для перехода на GigaAM v4 (чистая логика - для проверок).
#[derive(Debug, PartialEq)]
pub enum MigrationStep {
    /// Ничего: прежней модели нет (новый пользователь - модель ставит знакомство) или выбран не встроенный движок.
    Nothing,
    /// GigaAM нет - скачать (запись пока идёт на прежней модели).
    Download,
    /// GigaAM готова - переключить настройку и удалить прежнюю модель.
    Switch,
}

pub fn migration_step(legacy_on_disk: bool, provider: Option<&str>, gigaam: Option<&ModelStatus>, downloading: bool) -> MigrationStep {
    if !legacy_on_disk || !matches!(provider, None | Some("") | Some("parakeet")) {
        return MigrationStep::Nothing;
    }
    match gigaam {
        Some(ModelStatus::Available) => MigrationStep::Switch,
        _ if downloading => MigrationStep::Nothing,
        _ => MigrationStep::Download,
    }
}

/// Переход на GigaAM v4 (0.4.16, Geo 02.12.2026: «паркет больше не нужен»). У кого на диске прежняя модель Parakeet,
/// GigaAM скачивается сама (с полоской загрузки, как при знакомстве); пока она качается, запись идёт на старой модели.
/// Когда GigaAM готова и прошла проверку на этом компьютере (`probe_gigaam`), настройка распознавания переключается на неё,
/// Parakeet удаляется (670 МБ). Если что-то не вышло - остаёмся на прежней модели, повтор при следующем запуске.
/// Пользователя, который выбрал Whisper или облачное распознавание, не трогаем.
pub async fn migrate_to_gigaam<R: Runtime>(app: AppHandle<R>) {
    if let Err(e) = parakeet_init().await {
        log::warn!("[gigaam] движок не запустился: {}", e);
        return;
    }
    let Some(engine) = PARAKEET_ENGINE.lock().ok().and_then(|g| g.as_ref().cloned()) else { return };
    let Some(state) = app.try_state::<crate::state::AppState>() else {
        log::warn!("[gigaam] база ещё не готова - переход при следующем запуске");
        return;
    };
    let pool = state.db_manager.pool().clone();
    let models = match engine.discover_models().await {
        Ok(m) => m,
        Err(e) => {
            log::warn!("[gigaam] не прочитать модели: {}", e);
            return;
        }
    };
    let legacy: Vec<ModelInfo> =
        models.iter().filter(|m| crate::parakeet_engine::is_legacy_parakeet(&m.name) && m.path.exists()).cloned().collect();
    let config = crate::database::repositories::setting::SettingsRepository::get_transcript_config(&pool).await.ok().flatten();
    let provider = config.as_ref().map(|c| c.provider.clone());
    let gigaam = models.iter().find(|m| m.name == crate::parakeet_engine::GIGAAM_MODEL).map(|m| m.status.clone());
    let downloading = engine.active_downloads.read().await.contains(crate::parakeet_engine::GIGAAM_MODEL);
    let step = migration_step(!legacy.is_empty(), provider.as_deref(), gigaam.as_ref(), downloading);
    log::info!("[gigaam] переход: прежних моделей на диске {}, движок {:?}, GigaAM {:?} -> {:?}", legacy.len(), provider, gigaam, step);
    match step {
        MigrationStep::Nothing => return,
        MigrationStep::Download => {
            if let Err(e) = parakeet_download_model(app.clone(), crate::parakeet_engine::GIGAAM_MODEL.to_string()).await {
                log::warn!("[gigaam] не скачалась ({}) - запись идёт на прежней модели, повтор при следующем запуске", e);
                return;
            }
            let ready = engine.discover_models().await.ok().map_or(false, |m| {
                m.iter().any(|x| x.name == crate::parakeet_engine::GIGAAM_MODEL && matches!(x.status, ModelStatus::Available))
            });
            if !ready {
                log::warn!("[gigaam] скачалась, но не прошла проверку - повтор при следующем запуске");
                return;
            }
        }
        MigrationStep::Switch => {}
    }
    if !probe_gigaam(&engine, &pool).await {
        return;
    }
    if let Err(e) = crate::database::repositories::setting::SettingsRepository::save_transcript_config(
        &pool,
        "parakeet",
        crate::parakeet_engine::GIGAAM_MODEL,
    )
    .await
    {
        log::warn!("[gigaam] настройка не переключилась: {}", e);
        return;
    }
    log::info!("[gigaam] распознавание переключено на GigaAM v4");
    // Прежняя модель: если она сейчас загружена (идёт запись) - удалим при следующем запуске.
    let loaded = engine.get_current_model().await;
    for m in legacy {
        if loaded.as_deref() == Some(m.name.as_str()) {
            log::info!("[gigaam] {} сейчас в работе - удалю при следующем запуске", m.name);
            continue;
        }
        match engine.delete_model(&m.name).await {
            Ok(_) => log::info!("[gigaam] прежняя модель {} удалена", m.name),
            Err(e) => log::warn!("[gigaam] прежнюю модель {} не удалить: {}", m.name, e),
        }
    }
    let _ = app.emit("transcription-model-switched", serde_json::json!({ "model": crate::parakeet_engine::GIGAAM_MODEL }));
    crate::tray::update_tray_menu(&app);
}

const PROBE_KEY: &str = "gigaam_probe";

/// Проверку можно запускать, если прошлая не оборвалась вместе с приложением (метка "started" осталась).
pub fn probe_allowed(mark: Option<&str>) -> bool {
    mark != Some("started")
}

async fn kv_get(pool: &sqlx::SqlitePool, key: &str) -> Option<String> {
    crate::insapp_server::ensure_kv_table(pool).await.ok()?;
    sqlx::query_as::<_, (String,)>("SELECT value FROM insapp_kv WHERE key = ?")
        .bind(key)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .map(|r| r.0)
}

async fn kv_set(pool: &sqlx::SqlitePool, key: &str, value: &str) -> bool {
    if crate::insapp_server::ensure_kv_table(pool).await.is_err() {
        return false;
    }
    sqlx::query("INSERT INTO insapp_kv (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value")
        .bind(key)
        .bind(value)
        .execute(pool)
        .await
        .is_ok()
}

/// Проверка GigaAM на этом компьютере до переключения: модель грузится и распознаёт секунду тишины. На Windows и
/// Intel-Маке выпуск 0.4.16 заранее не проверялся - если движок там не справится (ошибка ort, битые файлы), человек
/// остаётся на прежней модели, а не без распознавания. Метка "started" ставится до проверки и меняется после: если
/// проверка уронила приложение целиком, метка останется - тогда переход больше не пробуем (иначе падение при каждом
/// запуске). Ошибка без падения ("failed") - повтор при следующем запуске.
async fn probe_gigaam(engine: &Arc<ParakeetEngine>, pool: &sqlx::SqlitePool) -> bool {
    if !probe_allowed(kv_get(pool, PROBE_KEY).await.as_deref()) {
        log::warn!("[gigaam] прошлая проверка модели оборвалась вместе с приложением - переход не пробую");
        return false;
    }
    let dir = engine.discover_models().await.ok().and_then(|m| {
        m.into_iter()
            .find(|x| x.name == crate::parakeet_engine::GIGAAM_MODEL && matches!(x.status, ModelStatus::Available))
            .map(|x| x.path)
    });
    let Some(dir) = dir else {
        log::warn!("[gigaam] готовая модель не найдена - повтор при следующем запуске");
        return false;
    };
    if !kv_set(pool, PROBE_KEY, "started").await {
        log::warn!("[gigaam] не записать метку проверки - повтор при следующем запуске");
        return false;
    }
    let probe = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let mut model = crate::parakeet_engine::gigaam::GigaamModel::new(&dir).map_err(|e| format!("{:?}", e))?;
        model.transcribe_samples(vec![0.0f32; 16_000]).map(|_| ()).map_err(|e| format!("{:?}", e))
    })
    .await;
    let ok = matches!(probe, Ok(Ok(())));
    match &probe {
        Ok(Ok(())) => log::info!("[gigaam] проверка: модель загрузилась и распознаёт"),
        Ok(Err(e)) => log::warn!("[gigaam] модель не заработала на этом компьютере ({}) - остаёмся на прежней", e),
        Err(e) => log::warn!("[gigaam] проверка модели упала ({}) - остаёмся на прежней", e),
    }
    kv_set(pool, PROBE_KEY, if ok { "ok" } else { "failed" }).await;
    ok
}

#[cfg(test)]
mod migration_tests {
    use super::*;

    #[test]
    fn migration_plan() {
        let ok = ModelStatus::Available;
        let missing = ModelStatus::Missing;
        // Новый пользователь: прежней модели нет - ничего (GigaAM ставит знакомство).
        assert_eq!(migration_step(false, Some("parakeet"), Some(&missing), false), MigrationStep::Nothing);
        // Обновился: Parakeet на диске, GigaAM нет - скачать; уже качается - ждать.
        assert_eq!(migration_step(true, Some("parakeet"), Some(&missing), false), MigrationStep::Download);
        assert_eq!(migration_step(true, None, None, false), MigrationStep::Download);
        assert_eq!(migration_step(true, Some("parakeet"), Some(&missing), true), MigrationStep::Nothing);
        // GigaAM готова - переключить и убрать старое.
        assert_eq!(migration_step(true, Some("parakeet"), Some(&ok), false), MigrationStep::Switch);
        // Выбран Whisper или облако - не трогаем.
        assert_eq!(migration_step(true, Some("localWhisper"), Some(&missing), false), MigrationStep::Nothing);
        assert_eq!(migration_step(true, Some("deepgram"), Some(&ok), false), MigrationStep::Nothing);
    }

    #[test]
    fn probe_runs_unless_last_one_crashed() {
        assert!(probe_allowed(None));
        assert!(probe_allowed(Some("failed")));
        assert!(probe_allowed(Some("ok")));
        assert!(!probe_allowed(Some("started")));
    }
}
