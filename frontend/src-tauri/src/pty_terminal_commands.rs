// Tauri-команды для pty_terminal и для запуска AI summary.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use tauri::{Emitter, Manager, Runtime, State};

use crate::pty_terminal::{PtyManager, SpawnRequest};
use crate::state::AppState;

#[tauri::command]
pub async fn pty_spawn<R: Runtime>(
    app: tauri::AppHandle<R>,
    state: State<'_, Arc<PtyManager>>,
    request: SpawnRequest,
) -> Result<String, String> {
    state.spawn(
        app,
        request.command,
        request.args,
        request.cwd,
        request.cols,
        request.rows,
        request.env,
    )
}

#[tauri::command]
pub async fn pty_write<R: Runtime>(
    _app: tauri::AppHandle<R>,
    state: State<'_, Arc<PtyManager>>,
    session_id: String,
    data: String,
) -> Result<(), String> {
    state.write(&session_id, data.as_bytes())
}

#[tauri::command]
pub async fn pty_resize<R: Runtime>(
    _app: tauri::AppHandle<R>,
    state: State<'_, Arc<PtyManager>>,
    session_id: String,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    state.resize(&session_id, cols, rows)
}

#[tauri::command]
pub async fn pty_kill<R: Runtime>(
    _app: tauri::AppHandle<R>,
    state: State<'_, Arc<PtyManager>>,
    session_id: String,
) -> Result<(), String> {
    state.kill(&session_id)
}

// ============================================================
// Настройки AI-резюме (хранятся в insapp_kv)
// ============================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiSummarySettings {
    /// Какой CLI-инструмент запускать: "claude", "codex", "custom"
    pub provider: String,
    /// Полная команда (для custom). Для claude/codex - имя в PATH.
    pub command: String,
    /// Аргументы (полезно для custom). Для claude/codex - можно пустые.
    pub args: Vec<String>,
    /// Формат передачи транскрипта: "markdown" или "json"
    pub format: String,
    /// Шаблон промпта.
    pub prompt_template: String,
    /// Использовать ли --print флаг (для claude/codex), чтобы получить stdout (а не интерактив).
    pub use_print_mode: bool,
    /// Модель Claude для фоновых резюме. «sonnet» - псевдоним CLI для ПОСЛЕДНЕЙ версии
    /// Sonnet: при выходе новой модели ничего менять не нужно.
    #[serde(default = "default_summary_model")]
    pub model: String,
    /// Сразу после завершения встречи делать резюме в фоне (только Claude).
    #[serde(default)]
    pub auto_summary: bool,
    /// Перед резюме вычитывать расшифровку (transcript_polish): термины, имена, мусор, паразиты.
    #[serde(default = "default_true")]
    pub polish: bool,
}

fn default_summary_model() -> String {
    "sonnet".to_string()
}

fn default_true() -> bool {
    true
}

impl Default for AiSummarySettings {
    fn default() -> Self {
        Self {
            provider: "claude".to_string(),
            command: "claude".to_string(),
            args: vec![],
            format: "markdown".to_string(),
            prompt_template: DEFAULT_PROMPT.to_string(),
            // claude провайдер всегда использует --print + bypassPermissions
            // (см. build_cli_invocation). Флаг оставлен для custom-команд.
            use_print_mode: true,
            model: default_summary_model(),
            auto_summary: false,
            polish: true,
        }
    }
}

// Архитектура:
// 1. claude запускается в TUI режиме - обычный интерактивный чат
// 2. Начальный промпт автоматически вводится через pty_write (bracketed paste)
// 3. AI выводит markdown резюме в чат, пользователь может править ("сократи раздел X")
// 4. Когда пользователь нажимает "Сохранить как резюме":
//    a. Frontend вызывает ai_summary_request_save
//    b. Backend через pty_write шлёт AI команду: "запиши финальную версию в файл <path>"
//    c. AI пишет файл через tool Write, отвечает "СОХРАНЕНО"
//    d. Backend polling-ом ждёт появления файла (до 30 сек)
//    e. Backend читает файл и возвращает markdown
//    f. Frontend вызывает ai_summary_save_result → БД + сервер + event
// 5. Файл - единственный источник истины. Никакой парсинг буфера не используется.
const DEFAULT_PROMPT: &str = "Ты пишешь ПРОТОКОЛ деловой встречи на русском - такой, по которому можно работать, \
а не пересказ. Читатель не был на встрече и должен за минуту понять: кто был, о чём договорились, что кому делать.\n\
\n\
Транскрипт встречи лежит в файле: {file}\n\
Прочитай его целиком (tool Read) и выведи в чат markdown-протокол.\n\
\n\
СТРУКТУРА (блоки выбирай ПО СОДЕРЖАНИЮ встречи - лишние не выдумывай, нужные добавляй):\n\
\n\
1) ШАПКА - три строки без заголовка:\n\
🗓 <О чём встреча - конкретно, не «Обсуждение вопросов»>\n\
<дата, длительность> · <Имя (компания)> · <Имена участников другой стороны (компания)>\n\
<одна строка: что именно смотрели/делали на встрече>\n\
\n\
2) 🎯 Итог - СРАЗУ вторым блоком, 3-5 пунктов: главные решения и что это значит. \
Не процесс, а результат.\n\
\n\
3) ДАЛЕЕ - смысловые блоки по темам встречи, каждый со своим эмодзи и говорящим заголовком. \
Примеры блоков (бери подходящие, придумывай свои по теме): \
✏️ Правки/задачи по продукту (нумерованный список с подпунктами и деталями), \
🪪 / 💳 Уточнить у <сторона> (открытые вопросы к смежникам, в конце строка «→ Флоу: <что из этого следует>»), \
📦 Пострелиз / бэклог (что осознанно вынесли за рамки), \
🔁 Риски и спорные места (позиция сторон + о чём договорились), \
🛟 Поддержка, ⏱ Сроки и SLA.\n\
\n\
4) ⏸ Запарковано - нумерованный список того, что отложили, и почему/чего ждём.\n\
\n\
5) ✅ Действия - РАЗБИТО ПО СТОРОНАМ (по компаниям/командам), с именами исполнителей:\n\
<Сторона 1>:\n\
• <кто>: <что сделать> <срок если назван>\n\
<Сторона 2>:\n\
• ...\n\
\n\
6) 📅 Сроки - ключевые даты, если звучали.\n\
\n\
ПРАВИЛА:\n\
- Конкретика вместо общих слов: имена, цифры, названия систем, сроки. \
Если в транскрипте есть подписи участников («Вы», «Собеседник 1», имена) - используй их, чтобы понять, кто что предложил.\n\
- Каждый пункт - самостоятельная мысль, по которой можно действовать. Не пиши «обсудили X» - пиши, ЧТО решили по X.\n\
- Стрелка → для следствий и выводов.\n\
- Живой деловой язык, без канцелярита и воды. Не пересказывай реплики подряд.\n\
- Транскрипт распознан автоматически: имена и термины могут быть искажены - восстанавливай по смыслу \
(например «пишка/фишка» → «API»), но НЕ выдумывай фактов, которых не было.\n\
- Если чего-то в встрече не было (например SLA) - просто не включай такой блок.\n\
\n\
ВАЖНО: не добавляй заголовок типа \"# Резюме: ...\" в начало - название встречи уже отображается в карточке. \
Начни сразу с шапки 🗓.\n\
\n\
Пиши по-русски, по-деловому, плотно - без вводных фраз и воды. Просто markdown в чат.\n\
\n\
После вывода я могу попросить правки (\"сократи\", \"добавь раздел Х\", \"перепиши action items\"). \
Выведи новую версию когда попрошу. Когда я нажму \"Сохранить как резюме\" - ты получишь команду записать \
финальную версию в файл, после этого нужно использовать tool Write для записи.";

const KV_AI_SETTINGS: &str = "ai_summary_settings";

async fn ensure_kv(pool: &SqlitePool) {
    let _ = crate::insapp_server::ensure_kv_table(pool).await;
}

/// Настройки из базы. Сбой чтения - ошибка, а не «настройки по умолчанию»: раньше он показывал
/// галочку авто-резюме снятой, а сохранение настроек поверх такого чтения снимало её по-настоящему
/// (Geo 02.10: «постоянно слетает галочка авто резюме»). Читаем с тремя попытками.
pub async fn try_load_ai_settings(pool: &SqlitePool) -> Result<AiSummarySettings, String> {
    ensure_kv(pool).await;
    let mut last = String::new();
    for attempt in 1..=3 {
        let row: Result<Option<(String,)>, _> =
            sqlx::query_as("SELECT value FROM insapp_kv WHERE key = ?")
                .bind(KV_AI_SETTINGS)
                .fetch_optional(pool)
                .await;
        match row {
            Ok(Some((json,))) => return Ok(parse_ai_settings(&json)),
            Ok(None) => return Ok(AiSummarySettings::default()),
            Err(e) => {
                last = e.to_string();
                log::warn!("[ai-settings] не прочитать настройки (попытка {}): {}", attempt, last);
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            }
        }
    }
    Err(format!("Не удалось прочитать настройки AI-резюме: {}", last))
}

/// Разбор сохранённых настроек. Если запись не разбирается целиком (поле другого вида) -
/// остальное по умолчанию, но галочку авто-резюме и модель сохраняем, если их видно.
fn parse_ai_settings(json: &str) -> AiSummarySettings {
    match serde_json::from_str::<AiSummarySettings>(json) {
        Ok(s) => s,
        Err(e) => {
            log::warn!("[ai-settings] настройки не разбираются ({}), остальное - по умолчанию", e);
            let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
            let mut s = AiSummarySettings::default();
            if let Some(a) = v.get("auto_summary").and_then(|x| x.as_bool()) {
                s.auto_summary = a;
            }
            if let Some(m) = v.get("model").and_then(|x| x.as_str()) {
                s.model = m.to_string();
            }
            s
        }
    }
}

/// Для чтения промпта и модели: при сбое - настройки по умолчанию (записывать их нельзя).
pub async fn load_ai_settings(pool: &SqlitePool) -> AiSummarySettings {
    try_load_ai_settings(pool).await.unwrap_or_default()
}

pub async fn save_ai_settings(
    pool: &SqlitePool,
    s: &AiSummarySettings,
) -> Result<(), sqlx::Error> {
    ensure_kv(pool).await;
    let json = serde_json::to_string(s).unwrap_or_default();
    sqlx::query(
        "INSERT INTO insapp_kv (key, value) VALUES (?, ?)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind(KV_AI_SETTINGS)
    .bind(&json)
    .execute(pool)
    .await?;
    Ok(())
}

#[tauri::command]
pub async fn ai_summary_get_settings<R: Runtime>(
    _app: tauri::AppHandle<R>,
    state: State<'_, AppState>,
) -> Result<AiSummarySettings, String> {
    let pool = state.db_manager.pool();
    try_load_ai_settings(pool).await
}

#[tauri::command]
pub async fn ai_summary_save_settings<R: Runtime>(
    _app: tauri::AppHandle<R>,
    state: State<'_, AppState>,
    settings: AiSummarySettings,
) -> Result<(), String> {
    let pool = state.db_manager.pool();
    // Галочку авто-резюме и модель экран настроек не показывает: берём их из
    // сохранённого, иначе старая копия настроек на экране молча выключила бы
    // авто-резюме, включённое на главной.
    let current = try_load_ai_settings(pool).await?;
    let mut settings = settings;
    settings.auto_summary = current.auto_summary;
    settings.model = current.model;
    log::info!("[ai-settings] настройки сохранены экраном настроек (авто-резюме: {})", settings.auto_summary);
    save_ai_settings(pool, &settings)
        .await
        .map_err(|e| format!("Не удалось сохранить настройки AI-резюме: {}", e))
}

/// Проверить наличие CLI в PATH (через which).
#[tauri::command]
pub async fn ai_summary_check_cli<R: Runtime>(
    _app: tauri::AppHandle<R>,
    command: String,
) -> Result<Option<String>, String> {
    // Если absolute path и existst - вернуть его
    let p = std::path::Path::new(&command);
    if p.is_absolute() && p.exists() {
        return Ok(Some(command));
    }

    // Иначе ищем в обогащённом PATH (GUI-приложение наследует урезанный
    // launchd-PATH, в котором нет ~/.local/bin и /opt/homebrew/bin).
    let enriched = crate::pty_terminal::enriched_path();
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("/"));
    if let Ok(path) = which::which_in(&command, Some(&enriched), cwd) {
        Ok(Some(path.to_string_lossy().to_string()))
    } else {
        Ok(None)
    }
}

// ============================================================
// "Сделать AI-резюме": подготовка транскрипта и запуск pty.
// ============================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SummarySessionStart {
    pub session_id: String,
    pub temp_file: String,
    pub command: String,
    pub args: Vec<String>,
}

#[tauri::command]
pub async fn ai_summary_start<R: Runtime>(
    app: tauri::AppHandle<R>,
    state_app: State<'_, AppState>,
    state_pty: State<'_, Arc<PtyManager>>,
    meeting_id: String,
    cols: u16,
    rows: u16,
) -> Result<SummarySessionStart, String> {
    // Защита от path traversal: meeting_id идёт в имена временного файла и файла резюме.
    if meeting_id.is_empty()
        || !meeting_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("Некорректный идентификатор встречи".to_string());
    }
    let pool = state_app.db_manager.pool();
    let settings = load_ai_settings(pool).await;

    // 1. Достаём транскрипт из БД
    let transcript_rows: Vec<(String, String, Option<f64>, Option<f64>)> = sqlx::query_as(
        "SELECT COALESCE(polished, transcript), timestamp, audio_start_time, audio_end_time
         FROM transcripts WHERE meeting_id = ? AND COALESCE(polished, transcript) <> ''
         ORDER BY audio_start_time ASC NULLS LAST, timestamp ASC",
    )
    .bind(&meeting_id)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Не удалось прочитать транскрипт: {}", e))?;

    if transcript_rows.is_empty() {
        return Err("Транскрипт встречи пуст".to_string());
    }

    // 2. Получаем title
    let meeting: Option<(String,)> =
        sqlx::query_as("SELECT title FROM meetings WHERE id = ?")
            .bind(&meeting_id)
            .fetch_optional(pool)
            .await
            .map_err(|e| format!("meeting fetch: {}", e))?;
    let title = meeting.map(|(t,)| t).unwrap_or_else(|| "Встреча".into());

    // 3. Формируем payload в выбранном формате
    let payload = if settings.format == "json" {
        let segments: Vec<serde_json::Value> = transcript_rows
            .iter()
            .map(|(text, timestamp, start, end)| {
                serde_json::json!({
                    "text": text,
                    "timestamp": timestamp,
                    "audio_start_time": start,
                    "audio_end_time": end,
                })
            })
            .collect();
        serde_json::to_string_pretty(&serde_json::json!({
            "title": title,
            "segments": segments,
        }))
        .unwrap_or_default()
    } else {
        let mut buf = format!("# {}\n\n", title);
        for (text, timestamp, start, _end) in &transcript_rows {
            let ts = start
                .map(format_ts)
                .unwrap_or_else(|| timestamp.clone());
            buf.push_str(&format!("**[{}]** {}\n\n", ts, text.trim()));
        }
        buf
    };

    // 4. Пишем во временный файл (в app_data_dir/temp)
    let app_data = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("app_data_dir: {}", e))?;
    let temp_dir = app_data.join("ai-summary-temp");
    std::fs::create_dir_all(&temp_dir).map_err(|e| format!("mkdir temp: {}", e))?;
    let ext = if settings.format == "json" { "json" } else { "md" };
    let temp_file = temp_dir.join(format!("{}.{}", meeting_id, ext));
    std::fs::write(&temp_file, payload).map_err(|e| format!("write temp: {}", e))?;

    // 4.5. Создаём папку summaries и путь куда AI запишет резюме.
    // Перед стартом удаляем старый файл если есть - чтобы потом точно знать
    // что AI создал свежий, а не остался прошлый.
    let summaries_dir = app_data.join("summaries");
    std::fs::create_dir_all(&summaries_dir).map_err(|e| format!("mkdir summaries: {}", e))?;
    let output_file = summaries_dir.join(format!("{}.md", meeting_id));
    let _ = std::fs::remove_file(&output_file);

    // 5. Готовим команду. Claude запускается в TUI режиме (без --print) -
    // чтобы пользователь мог давать правки в чат после первого ответа.
    // Промпт автоматически вводится через pty_write после задержки.
    let (cmd, args, full_prompt) =
        build_cli_invocation(&settings, &temp_file, &output_file, &title);

    // 6. Запускаем pty
    let mut env = HashMap::new();
    env.insert(
        "INSAPP_MEETING_ID".to_string(),
        meeting_id.clone(),
    );
    env.insert("INSAPP_MEETING_TITLE".to_string(), title.clone());
    env.insert("INSAPP_SUMMARY_OUTPUT".to_string(), output_file.to_string_lossy().to_string());

    // Изолированный cwd для pty: папка данных приложения (app_data_dir =
    // <dirs::data_dir()>/tech.insap.meet), а НЕ домашняя/"/". Без явного cwd
    // shell+claude стартуют в cwd GUI-процесса (HOME или "/") и обращаются к
    // защищённым папкам (~/Desktop, ~/Documents, ~/Downloads, ~/Pictures), из-за
    // чего macOS сыпет TCC-запросами доступа. Для AI-резюме нужен только temp-файл
    // транскрипта, поэтому стартуем процесс в безопасной app-папке.
    // app_data уже существует (выше create_dir_all для подпапок temp/summaries).
    std::fs::create_dir_all(&app_data).map_err(|e| format!("mkdir app_data: {}", e))?;
    let pty_cwd = Some(app_data.to_string_lossy().to_string());

    let session_id = state_pty.spawn(
        app.clone(),
        cmd.clone(),
        args.clone(),
        pty_cwd,
        cols,
        rows,
        env,
    )?;

    // 7. Через 2.5 сек "набираем" промпт в claude через bracketed paste:
    // escape-последовательности \x1b[200~ ... \x1b[201~ говорят терминалу
    // что это вставленный текст, а не интерактивный ввод. Это даёт claude
    // принять многострочный промпт как одно сообщение. В конце \r - Enter.
    if matches!(settings.provider.as_str(), "claude" | "codex") && !full_prompt.is_empty() {
        let pty_manager = state_pty.inner().clone();
        let session_id_clone = session_id.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
            // Раздельная отправка (как в ai_summary_request_save): вставка,
            // пауза, ОТДЕЛЬНЫЙ Enter. Склеенный `\r` после \x1b[201~ TUI
            // claude/codex отправляет НЕ всегда (~30% промахов, проверено
            // pty-репро) - тогда резюме не начинало генерироваться.
            let paste = format!("\x1b[200~{}\x1b[201~", full_prompt);
            let _ = pty_manager.write(&session_id_clone, paste.as_bytes());
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            let _ = pty_manager.write(&session_id_clone, b"\r");
        });
    }

    Ok(SummarySessionStart {
        session_id,
        temp_file: temp_file.to_string_lossy().to_string(),
        command: cmd,
        args,
    })
}

fn format_ts(seconds: f64) -> String {
    let t = seconds as u64;
    let h = t / 3600;
    let m = (t % 3600) / 60;
    let s = t % 60;
    if h > 0 {
        format!("{:02}:{:02}:{:02}", h, m, s)
    } else {
        format!("{:02}:{:02}", m, s)
    }
}

/// Сохранить markdown-резюме встречи в локальную БД и отправить на сервер Insapp.
#[tauri::command]
pub async fn ai_summary_save_result<R: Runtime>(
    app: tauri::AppHandle<R>,
    state: State<'_, AppState>,
    meeting_id: String,
    summary_markdown: String,
) -> Result<serde_json::Value, String> {
    let pool = state.db_manager.pool();
    let now = chrono::Utc::now().to_rfc3339();

    // Отправляем на сервер Insapp (как summary kind) ДО записи в БД,
    // чтобы вписать актуальный sync_status в JSON и UI окна митинга видел
    // его сразу при fetchMeetingSummary - не пришлось перезапрашивать.
    let settings = crate::insapp_server::load_settings(pool).await;
    let api_key = crate::insapp_server::get_api_key();

    let title: Option<(String,)> =
        sqlx::query_as("SELECT title FROM meetings WHERE id = ?")
            .bind(&meeting_id)
            .fetch_optional(pool)
            .await
            .map_err(|e| format!("title fetch: {}", e))?;
    let title = title.map(|(t,)| t).unwrap_or_else(|| "Встреча".to_string());

    let mut meta = crate::insapp_server::TranscriptMeta::for_transcript(
        &meeting_id,
        &format!("Резюме: {}", title),
        None,
    );
    meta.kind = "summary".to_string();

    let sync_status = if settings.auto_upload && !api_key.is_empty() {
        match crate::insapp_server::upload_transcript(
            &settings.server_url,
            &api_key,
            &summary_markdown,
            &meta,
        )
        .await
        {
            Ok(s) => s,
            Err(_) => crate::insapp_server::SyncStatus::Pending,
        }
    } else {
        crate::insapp_server::SyncStatus::Disabled
    };

    let sync_status_str = match sync_status {
        crate::insapp_server::SyncStatus::Sent => "sent",
        crate::insapp_server::SyncStatus::Pending => "pending",
        crate::insapp_server::SyncStatus::Failed => "failed",
        crate::insapp_server::SyncStatus::Disabled => "disabled",
    };

    // Записываем в summary_processes как result + status=completed.
    // Поле "markdown" - frontend api_get_summary читает именно его
    // (см. fetchMeetingSummary в meeting-details/page.tsx -> parsedData.markdown).
    // Поле "sync_status" - чтобы UI окна митинга показал badge статуса
    // отправки на сервер (а не только в терминале).
    let result_json = serde_json::json!({
        "markdown": summary_markdown,
        "format": "markdown",
        "source": "ai_terminal",
        "sync_status": sync_status_str,
        "synced_at": &now,
    })
    .to_string();

    sqlx::query(
        "INSERT INTO summary_processes (meeting_id, status, created_at, updated_at, result)
         VALUES (?, 'completed', ?, ?, ?)
         ON CONFLICT(meeting_id) DO UPDATE SET
            status = 'completed',
            updated_at = excluded.updated_at,
            result = excluded.result",
    )
    .bind(&meeting_id)
    .bind(&now)
    .bind(&now)
    .bind(&result_json)
    .execute(pool)
    .await
    .map_err(|e| format!("Не удалось сохранить резюме в БД: {}", e))?;

    let _ = app.emit("ai-summary-saved", &meeting_id);

    Ok(serde_json::json!({
        "saved": true,
        "sync_status": sync_status_str,
    }))
}

/// Точечно переотправить уже сохранённое резюме на сервер
/// (например, если auto_upload был выключен или сервер был недоступен).
/// Берёт markdown из summary_processes.result, шлёт, обновляет sync_status.
#[tauri::command]
pub async fn ai_summary_resend_to_server<R: Runtime>(
    app: tauri::AppHandle<R>,
    state: State<'_, AppState>,
    meeting_id: String,
) -> Result<serde_json::Value, String> {
    let pool = state.db_manager.pool();

    let row: Option<(String,)> =
        sqlx::query_as("SELECT result FROM summary_processes WHERE meeting_id = ?")
            .bind(&meeting_id)
            .fetch_optional(pool)
            .await
            .map_err(|e| format!("Не удалось прочитать резюме: {}", e))?;

    let result_str = row
        .map(|(r,)| r)
        .ok_or_else(|| "Резюме не найдено".to_string())?;

    let mut parsed: serde_json::Value = serde_json::from_str(&result_str)
        .map_err(|e| format!("Не удалось распарсить result: {}", e))?;

    let markdown = parsed
        .get("markdown")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "В резюме нет поля markdown".to_string())?
        .to_string();

    let title: Option<(String,)> =
        sqlx::query_as("SELECT title FROM meetings WHERE id = ?")
            .bind(&meeting_id)
            .fetch_optional(pool)
            .await
            .map_err(|e| format!("title fetch: {}", e))?;
    let title = title.map(|(t,)| t).unwrap_or_else(|| "Встреча".to_string());

    let api_key = crate::insapp_server::get_api_key();
    if api_key.is_empty() {
        return Err("Не задан API-ключ Insapp (Настройки -> Сервер Insapp)".to_string());
    }
    let settings = crate::insapp_server::load_settings(pool).await;

    let mut meta = crate::insapp_server::TranscriptMeta::for_transcript(
        &meeting_id,
        &format!("Резюме: {}", title),
        None,
    );
    meta.kind = "summary".to_string();

    let sync_status = match crate::insapp_server::upload_transcript(
        &settings.server_url,
        &api_key,
        &markdown,
        &meta,
    )
    .await
    {
        Ok(s) => s,
        Err(_) => crate::insapp_server::SyncStatus::Failed,
    };

    let sync_status_str = match sync_status {
        crate::insapp_server::SyncStatus::Sent => "sent",
        crate::insapp_server::SyncStatus::Pending => "pending",
        crate::insapp_server::SyncStatus::Failed => "failed",
        crate::insapp_server::SyncStatus::Disabled => "disabled",
    };

    let now = chrono::Utc::now().to_rfc3339();
    if let Some(obj) = parsed.as_object_mut() {
        obj.insert("sync_status".into(), serde_json::Value::String(sync_status_str.into()));
        obj.insert("synced_at".into(), serde_json::Value::String(now.clone()));
    }
    let new_result = parsed.to_string();

    sqlx::query(
        "UPDATE summary_processes SET result = ?, updated_at = ? WHERE meeting_id = ?",
    )
    .bind(&new_result)
    .bind(&now)
    .bind(&meeting_id)
    .execute(pool)
    .await
    .map_err(|e| format!("Не удалось обновить sync_status: {}", e))?;

    let _ = app.emit("ai-summary-saved", &meeting_id);

    Ok(serde_json::json!({
        "sync_status": sync_status_str,
    }))
}

fn build_cli_invocation(
    settings: &AiSummarySettings,
    transcript_path: &PathBuf,
    output_path: &PathBuf,
    title: &str,
) -> (String, Vec<String>, String) {
    let output_str = output_path.to_string_lossy().to_string();
    let transcript_str = transcript_path.to_string_lossy().to_string();
    // Убираем управляющие символы из названия встречи (берётся из БД): символ
    // \x1b мог сломать bracketed-paste и подсунуть команды в claude TUI.
    let safe_title: String = title
        .chars()
        .map(|c| if (c as u32) < 0x20 { ' ' } else { c })
        .collect();
    let prompt = settings
        .prompt_template
        .replace("{title}", &safe_title)
        .replace("{file}", &transcript_str)
        .replace("{output}", &output_str);

    match settings.provider.as_str() {
        "claude" => {
            // claude в TUI режиме - пользователь видит интерактивный чат.
            // --add-dir на обе папки (транскрипт для Read, summaries для Write позже)
            // --permission-mode bypassPermissions - чтобы tool Write при Save сработал
            //   без интерактивного диалога "разрешить?"
            // --allowedTools Write,Read - явный whitelist
            let transcript_dir = transcript_path
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            let summaries_dir = output_path
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            let args = vec![
                "--permission-mode".to_string(),
                "bypassPermissions".to_string(),
                "--add-dir".to_string(),
                transcript_dir,
                "--add-dir".to_string(),
                summaries_dir,
                "--allowedTools".to_string(),
                "Write,Read".to_string(),
            ];
            (settings.command.clone(), args, prompt)
        }
        "codex" => {
            // Codex CLI в интерактивном режиме
            let args = vec![];
            (settings.command.clone(), args, prompt)
        }
        _ => {
            // custom - пробрасываем как есть, добавляем путь файла в конец
            let mut args = settings.args.clone();
            args.push(transcript_str);
            (settings.command.clone(), args, prompt)
        }
    }
}

/// Через pty_write шлёт AI команду записать финальную версию в файл и polling-ом
/// ждёт появления файла. Возвращает прочитанный markdown.
///
/// Вызывается когда пользователь нажимает "Сохранить как резюме" - так файл
/// создаётся ПО ЗАПРОСУ пользователя, а не сразу. До этого AI просто общается
/// в чате как обычно.
#[tauri::command]
pub async fn ai_summary_request_save<R: Runtime>(
    app: tauri::AppHandle<R>,
    state_pty: State<'_, Arc<PtyManager>>,
    session_id: String,
    meeting_id: String,
) -> Result<String, String> {
    // Защита от path traversal: meeting_id идёт в имя файла. Допускаем только
    // безопасные символы (буквы/цифры/-/_), иначе "../.." увёл бы запись за пределы папки.
    if meeting_id.is_empty()
        || !meeting_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("Некорректный идентификатор встречи".to_string());
    }
    let app_data = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("app_data_dir: {}", e))?;
    let summaries_dir = app_data.join("summaries");
    std::fs::create_dir_all(&summaries_dir).map_err(|e| format!("mkdir summaries: {}", e))?;
    let output_file = summaries_dir.join(format!("{}.md", meeting_id));

    // Удаляем старый файл если есть - чтобы polling увидел именно свежий
    // (созданный AI прямо сейчас в ответ на нашу save-команду).
    let _ = std::fs::remove_file(&output_file);

    // Шлём AI команду через bracketed paste + Enter.
    // Bracketed paste нужен для многострочного ввода в claude TUI -
    // иначе \n трактуется как submit и команда отправится по частям.
    let save_command = format!(
        "Запиши текущую финальную версию резюме встречи в файл по пути {} используя tool Write. \
        Содержимое - markdown резюме которое ты только что показал в чате. \
        После записи кратко скажи в чате: СОХРАНЕНО.",
        output_file.to_string_lossy()
    );
    // ВАЖНО (баг «срабатывало со второго раза», проверено pty-репродукцией):
    // Enter нельзя склеивать со вставкой. Если слать `\x1b[200~..\x1b[201~\r`
    // одним куском, TUI claude/codex ~30% случаев НЕ трактует `\r` как submit -
    // текст повисает в поле, AI его не получает, ждём таймаут зря.
    // Правильно: (1) вставить текст, (2) дать TUI обработать, (3) ОТДЕЛЬНЫМ
    // нажатием Enter отправить. Этот паттерн в репро = 100% отправок.
    let paste = format!("\x1b[200~{}\x1b[201~", save_command);
    state_pty.write(&session_id, paste.as_bytes())?;
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    state_pty.write(&session_id, b"\r")?;

    // Polling файла каждую 1 сек. При корректной отправке AI отвечает за секунды
    // и цикл возвращается СРАЗУ как файл появился (мгновенно при норме).
    // Страховка: если файла нет за ~8 сек (крайне редкий промах Enter в TUI) -
    // ОДИН РАЗ досылаем одиночный Enter. БЕЗ повторной вставки -> текст промпта
    // не задваивается. Безопасно: лишний Enter во время генерации - no-op в claude.
    // 120 сек - запас на медленную генерацию длинной встречи.
    let mut nudged = false;
    for i in 0..120 {
        tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
        if let Ok(content) = std::fs::read_to_string(&output_file) {
            if content.trim().len() > 30 {
                return Ok(content);
            }
        }
        if !nudged && i >= 8 {
            let _ = state_pty.write(&session_id, b"\r");
            nudged = true;
        }
    }

    Err("AI не записал файл за 2 минуты. Попробуй ещё раз или попроси AI повторить.".to_string())
}

/// Прочитать резюме созданное AI (через tool Write) из summaries/<meeting_id>.md.
/// Возвращает None если файла нет — фронт fallback на парсинг буфера.
#[tauri::command]
pub async fn ai_summary_read_file<R: Runtime>(
    app: tauri::AppHandle<R>,
    meeting_id: String,
) -> Result<Option<String>, String> {
    let app_data = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("app_data_dir: {}", e))?;
    let path = app_data.join("summaries").join(format!("{}.md", meeting_id));
    match std::fs::read_to_string(&path) {
        Ok(content) => {
            if content.trim().is_empty() {
                Ok(None)
            } else {
                Ok(Some(content))
            }
        }
        Err(_) => Ok(None),
    }
}

// ============================================================
// МАССОВОЕ СОЗДАНИЕ РЕЗЮМЕ
// ============================================================
//
// Кнопка «Резюме для всех» на главной. В отличие от одиночного режима
// (интерактивный терминал), здесь CLI запускается НЕИНТЕРАКТИВНО и отдаёт
// готовый markdown в stdout - иначе на каждую встречу открывался бы терминал.
//
// Поддерживаются оба инструмента, как настроено у пользователя:
//   claude -> claude --print <промпт>
//   codex  -> codex exec <промпт>
// Встречи обрабатываются ПО ОЧЕРЕДИ: параллельный запуск упёрся бы в лимиты
// подписки и грел бы машину.

/// Идёт ли сейчас массовое создание резюме + флаг остановки.
/// Нужны, чтобы окно показывало реальный ход работы и умело прерывать очередь.
static BATCH_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static BATCH_CANCEL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Состояние пакетной генерации резюме - живёт в бэкенде, а не в окне.
///
/// Зачем: окно с прогрессом можно свернуть и открыть снова, при этом React-компонент
/// пересоздаётся и всё, что он помнил, теряется - полоса откатывалась на 0%, список
/// встреч показывался как «ещё не начатые», плавный рост начинался заново. Здесь
/// хранится правда о ходе работы, и окно при открытии просто её забирает.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct BatchState {
    pub done: usize,
    pub total: usize,
    pub failed: usize,
    /// Какая встреча обрабатывается прямо сейчас.
    pub current_id: Option<String>,
    pub current_title: Option<String>,
    /// Когда взялись за текущую встречу (unix-время, мс) - от него окно
    /// считает «идёт N секунд» и плавный рост полосы.
    pub current_started_ms: Option<u64>,
    /// Состояние каждой встречи очереди: id -> "wait" | "running" | "done" | "error".
    pub items: Vec<BatchItem>,
    pub cancelled: bool,
    pub finished: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct BatchItem {
    pub id: String,
    pub title: String,
    pub state: String,
    pub error: Option<String>,
}

static BATCH_STATE: std::sync::Mutex<Option<BatchState>> = std::sync::Mutex::new(None);

/// Процесс, который прямо сейчас делает резюме.
///
/// Нужен, чтобы «Остановить» срабатывало сразу. Раньше отмена лишь поднимала
/// флаг, а цикл смотрел на него только ПЕРЕД следующей встречей - на часовой
/// записи это означало ждать несколько минут, и кнопка выглядела мёртвой.
static CURRENT_CHILD_PID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn batch_state_set(f: impl FnOnce(&mut BatchState)) {
    if let Ok(mut guard) = BATCH_STATE.lock() {
        if let Some(st) = guard.as_mut() {
            f(st);
        }
    }
}

/// Текущий ход пакетной генерации - окно запрашивает при открытии,
/// чтобы показать реальное состояние, а не начинать с нуля.
#[tauri::command]
pub fn ai_summary_batch_status() -> Option<BatchState> {
    BATCH_STATE.lock().ok().and_then(|g| g.clone())
}


/// Остановить массовое создание резюме. Текущая встреча дорабатывается,
/// следующие не запускаются.
#[tauri::command]
pub fn ai_summary_cancel_batch() {
    BATCH_CANCEL.store(true, std::sync::atomic::Ordering::Relaxed);

    // Снимаем процесс, который обрабатывает встречу прямо сейчас - иначе
    // остановка ждала бы окончания текущей встречи (это минуты).
    let pid = CURRENT_CHILD_PID.swap(0, std::sync::atomic::Ordering::Relaxed);
    if pid > 0 {
        #[cfg(unix)]
        { let _ = std::process::Command::new("kill").args(["-TERM", &pid.to_string()]).output(); }
        #[cfg(windows)]
        { let _ = std::process::Command::new("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).output(); }
        log::info!("[bulk-summary] остановка: снял процесс {}", pid);
    }
    log::info!("[bulk-summary] запрошена остановка");
}

/// Идёт ли сейчас массовая обработка (чтобы окно не запускало вторую).
#[tauri::command]
pub fn ai_summary_batch_running() -> bool {
    BATCH_RUNNING.load(std::sync::atomic::Ordering::Relaxed)
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct BatchProgress {
    pub done: usize,
    pub total: usize,
    pub meeting_id: String,
    pub title: String,
    pub ok: bool,
    pub error: Option<String>,
}

/// Собрать транскрипт встречи в markdown-файл и вернуть путь + название.
async fn prepare_transcript_file<R: Runtime>(
    app: &tauri::AppHandle<R>,
    pool: &SqlitePool,
    meeting_id: &str,
) -> Result<(PathBuf, String), String> {
    let app_data = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("app_data_dir: {}", e))?;
    prepare_transcript_file_in(&app_data.join("ai-summary-temp"), pool, meeting_id).await
}

/// То же без окна приложения: файл транскрипта - в указанной папке (examples/resummarize.rs).
pub async fn prepare_transcript_file_in(
    temp_dir: &std::path::Path,
    pool: &SqlitePool,
    meeting_id: &str,
) -> Result<(PathBuf, String), String> {
    // Текст - вычитанный, если вычитка была (см. transcript_polish).
    let rows: Vec<(String, String, Option<f64>, Option<f64>)> = sqlx::query_as(
        "SELECT COALESCE(polished, transcript), timestamp, audio_start_time, audio_end_time
         FROM transcripts WHERE meeting_id = ? ORDER BY audio_start_time ASC NULLS LAST, timestamp ASC",
    )
    .bind(meeting_id)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Не прочитать транскрипт: {}", e))?;

    if rows.is_empty() {
        return Err("Транскрипт пуст".to_string());
    }

    let title: String = sqlx::query_as::<_, (String,)>("SELECT title FROM meetings WHERE id = ?")
        .bind(meeting_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .map(|(t,)| t)
        .unwrap_or_else(|| "Встреча".to_string());

    // Имена участников, если пользователь их задавал - чтобы резюме писало
    // «Иван», а не «Собеседник 1».
    let names: std::collections::HashMap<String, String> =
        crate::database::repositories::transcript::TranscriptsRepository::get_speaker_names(pool, meeting_id)
            .await
            .unwrap_or_default()
            .into_iter()
            .collect();
    let speakers: Vec<(String, Option<String>)> = sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT COALESCE(polished, transcript), speaker FROM transcripts WHERE meeting_id = ?
         ORDER BY audio_start_time ASC NULLS LAST, timestamp ASC",
    )
    .bind(meeting_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut buf = format!("# {}\n\n", title);
    // Русская ли встреча - чтобы выбросить короткие обрывки латиницей («In», «Yeah.»).
    let nonempty: Vec<&String> = rows.iter().map(|r| &r.0).filter(|t| !t.trim().is_empty()).collect();
    let russian = crate::audio::fillers::is_russian_context(
        nonempty.iter().filter(|t| crate::audio::fillers::has_cyrillic(t)).count() as u64,
        nonempty.len() as u64,
    );
    for (i, (text, ts, start, _end)) in rows.iter().enumerate() {
        // Реплики из одних слов-паразитов («Uh.», «Um») и обрывки латиницей в русской встрече
        // резюме не нужны - это шум распознавания.
        if text.trim().is_empty()
            || crate::audio::fillers::is_filler_only(text)
            || (russian && crate::audio::fillers::is_latin_snippet(text))
        {
            continue;
        }
        let stamp = start
            .map(|s| {
                let t = s as u64;
                format!("{:02}:{:02}", t / 60, t % 60)
            })
            .unwrap_or_else(|| ts.clone());
        let who = speakers
            .get(i)
            .and_then(|(_, sp)| sp.as_deref())
            .and_then(|k| crate::insapp_server::speaker_display_name(k, &names));
        match who {
            Some(name) => buf.push_str(&format!("**[{}]** **{}:** {}\n\n", stamp, name, text.trim())),
            None => buf.push_str(&format!("**[{}]** {}\n\n", stamp, text.trim())),
        }
    }

    std::fs::create_dir_all(temp_dir).map_err(|e| format!("mkdir: {}", e))?;
    let file = temp_dir.join(format!("{}-batch.md", meeting_id));
    std::fs::write(&file, buf).map_err(|e| format!("write: {}", e))?;
    Ok((file, title))
}

/// Метка ошибки «Claude не авторизован» - по ней интерфейс предлагает «Войти в Claude».
pub const AUTH_ERROR: &str = "AUTH: Claude не авторизован - войди в свой аккаунт Claude";

/// Похоже ли сообщение CLI на истёкший/отсутствующий вход.
fn is_auth_error(msg: &str) -> bool {
    let m = msg.to_lowercase();
    ["failed to authenticate", "oauth", "not logged in", "please run /login", "invalid api key", "authentication_error", "login required"]
        .iter()
        .any(|k| m.contains(k))
}

/// Путь к CLI (с обогащённым PATH: у GUI-приложения урезанный PATH).
fn resolve_cli(command: &str) -> Option<PathBuf> {
    let p = std::path::Path::new(command);
    if p.is_absolute() && p.exists() {
        return Some(p.to_path_buf());
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    which::which_in(command, Some(crate::pty_terminal::enriched_path()), cwd).ok()
}

/// Вошёл ли пользователь в Claude. Проверка локальная и бесплатная
/// (`claude auth status --json`), запросов к модели не делает.
async fn claude_logged_in(cli: &std::path::Path) -> Option<bool> {
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        tokio::process::Command::new(cli)
            .args(["auth", "status", "--json"])
            .env("PATH", crate::pty_terminal::enriched_path())
            .stdin(std::process::Stdio::null())
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let v: serde_json::Value = serde_json::from_str(text.trim()).ok()?;
    v.get("loggedIn").and_then(|x| x.as_bool())
}

/// Готовность фоновых резюме - для галочки на главной и кнопки на встрече.
#[derive(Debug, Clone, Serialize)]
pub struct SummaryReadiness {
    pub provider: String,
    /// Путь к CLI, если найден.
    pub cli_path: Option<String>,
    /// Для Claude: вошёл ли пользователь (None - не удалось проверить).
    pub logged_in: Option<bool>,
    /// Всё готово для фоновых резюме через Claude.
    pub claude_ready: bool,
    pub auto_summary: bool,
    pub model: String,
}

async fn readiness(pool: &SqlitePool) -> Result<SummaryReadiness, String> {
    let s = try_load_ai_settings(pool).await?;
    let cli = resolve_cli(&s.command);
    let logged_in = match (&cli, s.provider.as_str()) {
        (Some(p), "claude") => claude_logged_in(p).await,
        _ => None,
    };
    Ok(SummaryReadiness {
        claude_ready: s.provider == "claude" && cli.is_some() && logged_in == Some(true),
        provider: s.provider.clone(),
        cli_path: cli.map(|p| p.to_string_lossy().to_string()),
        logged_in,
        auto_summary: s.auto_summary,
        model: s.model.clone(),
    })
}

#[tauri::command]
pub async fn ai_summary_status<R: Runtime>(
    _app: tauri::AppHandle<R>,
    state: State<'_, AppState>,
) -> Result<SummaryReadiness, String> {
    readiness(state.db_manager.pool()).await
}

/// Включить/выключить авто-резюме после встречи.
#[tauri::command]
pub async fn ai_summary_set_auto<R: Runtime>(
    _app: tauri::AppHandle<R>,
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<SummaryReadiness, String> {
    let pool = state.db_manager.pool();
    let mut s = try_load_ai_settings(pool).await?;
    s.auto_summary = enabled;
    save_ai_settings(pool, &s)
        .await
        .map_err(|e| format!("Не удалось сохранить настройку: {}", e))?;
    log::info!("[auto-summary] галочка: {}", if enabled { "включена" } else { "выключена" });
    readiness(pool).await
}

// ------------------------------------------------------------
// Фоновые резюме: одна встреча = одно задание, без терминала.
// Используются кнопкой «Сделать AI-резюме» и авто-резюме после встречи.
// ------------------------------------------------------------

/// Встречи, для которых резюме готовится прямо сейчас: id -> (начало, мс; источник).
static SUMMARY_JOBS: once_cell::sync::Lazy<std::sync::Mutex<HashMap<String, (u64, String)>>> =
    once_cell::sync::Lazy::new(|| std::sync::Mutex::new(HashMap::new()));

#[derive(Debug, Clone, Serialize)]
pub struct SummaryJobEvent {
    pub meeting_id: String,
    pub title: String,
    /// "running" | "done" | "error"
    pub state: String,
    /// "manual" | "auto"
    pub source: String,
    pub started_ms: u64,
    pub error: Option<String>,
    /// Ошибка - из-за отсутствия входа в Claude.
    pub auth_error: bool,
}

async fn meeting_title(pool: &SqlitePool, meeting_id: &str) -> String {
    sqlx::query_as::<_, (String,)>("SELECT title FROM meetings WHERE id = ?")
        .bind(meeting_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .map(|(t,)| t)
        .unwrap_or_default()
}

/// Словарь встречи будущим значением, которое можно ждать из нескольких мест (вычитка и сверка резюме) -
/// собирается один раз.
pub(crate) type GlossaryFuture = futures_util::future::Shared<
    futures_util::future::BoxFuture<'static, crate::meeting_glossary::MeetingGlossary>,
>;

pub(crate) fn glossary_future(pool: &SqlitePool, meeting_id: &str, settings: &AiSummarySettings) -> GlossaryFuture {
    use futures_util::FutureExt;
    let (pool, mid, settings) = (pool.clone(), meeting_id.to_string(), settings.clone());
    let fut = async move { crate::meeting_glossary::prepare(&pool, &mid, &settings).await }.boxed().shared();
    // Shared сам по себе ленивый - запускаем сразу, чтобы словарь собирался параллельно с резюме.
    tauri::async_runtime::spawn(fut.clone());
    fut
}

/// Подписать собеседников, которых резюме узнало по разговору (meeting_glossary::apply_speakers). Открытый экран
/// встречи узнаёт об этом событием "speaker-names-updated" и перечитывает имена. Возвращает число подписанных.
async fn name_speakers<R: Runtime>(
    app: &tauri::AppHandle<R>,
    pool: &SqlitePool,
    meeting_id: &str,
    speakers: Vec<crate::meeting_glossary::SpeakerGuess>,
) -> usize {
    let g = crate::meeting_glossary::MeetingGlossary { terms: Vec::new(), speakers };
    let named = crate::meeting_glossary::apply_speakers(pool, meeting_id, &g).await;
    if named > 0 {
        let _ = app.emit("speaker-names-updated", serde_json::json!({ "meeting_id": meeting_id }));
    }
    named
}

/// Запустить фоновое резюме встречи. Возвращается сразу; ход работы - событиями
/// `summary-job`, готовое резюме - событием `ai-summary-saved` (страница встречи
/// подхватывает его сама).
pub async fn start_summary_job<R: Runtime>(
    app: tauri::AppHandle<R>,
    pool: SqlitePool,
    meeting_id: String,
    source: &str,
) -> Result<(), String> {
    // Встреча уже в работе - не запускаем второй раз (двойной клик, авто + кнопка,
    // обработка в окне «Резюме для всех»).
    let busy_in_batch = BATCH_RUNNING.load(std::sync::atomic::Ordering::Relaxed)
        && BATCH_STATE
            .lock()
            .ok()
            .and_then(|g| g.as_ref().and_then(|st| st.current_id.clone()))
            .as_deref()
            == Some(meeting_id.as_str());
    let started_ms = now_ms();
    {
        let mut jobs = SUMMARY_JOBS.lock().map_err(|_| "jobs lock".to_string())?;
        if busy_in_batch || jobs.contains_key(&meeting_id) {
            return Err("Резюме этой встречи уже готовится".to_string());
        }
        jobs.insert(meeting_id.clone(), (started_ms, source.to_string()));
    }

    let settings = load_ai_settings(&pool).await;
    let title = meeting_title(&pool, &meeting_id).await;
    let ev = |state: &str, error: Option<String>| SummaryJobEvent {
        meeting_id: meeting_id.clone(),
        title: title.clone(),
        state: state.to_string(),
        source: source.to_string(),
        started_ms,
        auth_error: error.as_deref() == Some(AUTH_ERROR),
        error,
    };
    let _ = app.emit("summary-job", ev("running", None));
    let running = ev("running", None);

    tauri::async_runtime::spawn(async move {
        let mid = running.meeting_id.clone();
        // Словарь встречи (19.11.2026) - один на всю встречу: как пишутся искажённые имена и названия; заодно
        // собеседники без имени получают имя, если оно ясно из разговора. Собирается сразу и параллельно:
        // вычитка его ждёт (куски без словаря пишут имя по-разному), резюме берёт его только на сверке написания.
        let glossary = glossary_future(&pool, &mid, &settings);
        // Вычитка расшифровки (Geo 14.10) - параллельно с резюме, резюме её не ждёт.
        let polish = {
            let (app, pool, mid, settings, glossary) =
                (app.clone(), pool.clone(), mid.clone(), settings.clone(), glossary.clone());
            tauri::async_runtime::spawn(async move {
                let glossary = glossary.await;
                crate::transcript_polish::polish_with_events(&app, &pool, &mid, &settings, &glossary).await
            })
        };
        let mut named = 0usize;
        let result = match prepare_transcript_file(&app, &pool, &mid).await {
            Ok((file, t)) => {
                let r = run_cli_once(&settings, &file, &t, false, glossary.clone()).await;
                let _ = std::fs::remove_file(&file);
                match r {
                    Ok((markdown, speakers)) => {
                        named = name_speakers(&app, &pool, &mid, speakers).await;
                        save_summary_markdown(&app, &pool, &mid, &markdown).await
                    }
                    Err(e) => Err(e),
                }
            }
            Err(e) => Err(e),
        };
        if let Ok(mut jobs) = SUMMARY_JOBS.lock() {
            jobs.remove(&mid);
        }
        let mut done = running.clone();
        match result {
            Ok(()) => {
                done.state = "done".to_string();
                log::info!("[summary-job] резюме {} готово ({})", mid, done.source);
                let _ = app.emit("ai-summary-saved", mid.clone());
            }
            Err(e) => {
                done.state = "error".to_string();
                done.auth_error = e == AUTH_ERROR;
                done.error = Some(e.clone());
                log::warn!("[summary-job] резюме {} не получилось: {}", mid, e);
            }
        }
        let _ = app.emit("summary-job", done);
        // Вычитка что-то поменяла или собеседники получили имена - расшифровка на сервере устарела, отправляем заново.
        if polish.await.unwrap_or(false) || named > 0 {
            crate::transcript_polish::upload_polished(&pool, &mid).await;
        }
    });
    Ok(())
}

/// Кнопка «Сделать AI-резюме»: резюме в фоне, без терминала.
#[tauri::command]
pub async fn ai_summary_generate<R: Runtime>(
    app: tauri::AppHandle<R>,
    state: State<'_, AppState>,
    meeting_id: String,
) -> Result<(), String> {
    let pool = state.db_manager.pool().clone();
    let r = readiness(&pool).await?;
    if r.cli_path.is_none() {
        return Err("Не найден инструмент для резюме. Проверь настройки AI-резюме.".to_string());
    }
    if r.provider == "claude" && r.logged_in == Some(false) {
        return Err(AUTH_ERROR.to_string());
    }
    start_summary_job(app, pool, meeting_id, "manual").await
}

/// Какие встречи сейчас в работе - чтобы открытая страница показала «готовится».
#[tauri::command]
pub fn ai_summary_jobs() -> Vec<serde_json::Value> {
    SUMMARY_JOBS
        .lock()
        .map(|j| {
            j.iter()
                .map(|(id, (ms, src))| serde_json::json!({ "meeting_id": id, "started_ms": ms, "source": src }))
                .collect()
        })
        .unwrap_or_default()
}

/// Авто-резюме после завершения встречи: если галочка включена и Claude готов.
/// Вызывается после сохранения встречи; ничего не ждёт и ничего не ломает при отказе.
pub fn maybe_auto_summary<R: Runtime>(app: tauri::AppHandle<R>, pool: SqlitePool, meeting_id: String) {
    tauri::async_runtime::spawn(async move {
        let r = match readiness(&pool).await {
            Ok(r) => r,
            Err(e) => {
                log::warn!("[auto-summary] пропуск {}: {}", meeting_id, e);
                return;
            }
        };
        if !r.auto_summary {
            log::info!("[auto-summary] выключено - встреча {} без авто-резюме", meeting_id);
            return;
        }
        if !r.claude_ready {
            log::warn!("[auto-summary] пропуск {}: Claude не готов (вход: {:?})", meeting_id, r.logged_in);
            // Сообщаем интерфейсу: авто-резюме включено, но не сработало - нужен вход.
            let _ = app.emit(
                "summary-job",
                SummaryJobEvent {
                    meeting_id: meeting_id.clone(),
                    title: meeting_title(&pool, &meeting_id).await,
                    state: "error".to_string(),
                    source: "auto".to_string(),
                    started_ms: now_ms(),
                    auth_error: r.logged_in == Some(false),
                    error: Some(if r.logged_in == Some(false) { AUTH_ERROR.to_string() } else { "Claude не настроен".to_string() }),
                },
            );
            return;
        }
        // Слишком короткая встреча (проверка звука, случайный старт) - резюме не нужно.
        let (n, chars): (i64, i64) = sqlx::query_as(
            "SELECT COUNT(*), COALESCE(SUM(LENGTH(transcript)), 0) FROM transcripts WHERE meeting_id = ?",
        )
        .bind(&meeting_id)
        .fetch_one(&pool)
        .await
        .unwrap_or((0, 0));
        if n < 8 || chars < 400 {
            log::info!("[auto-summary] пропуск {}: встреча слишком короткая ({} реплик)", meeting_id, n);
            return;
        }
        if let Err(e) = start_summary_job(app, pool, meeting_id.clone(), "auto").await {
            log::warn!("[auto-summary] {} не запущено: {}", meeting_id, e);
        }
    });
}

/// Папка «памяти» для фонового резюме.
///
/// Geo 30.09: резюме искажало партнёров и термины («Памбаду» вместо Pampadu, «гроз КВ» вместо gross КВ):
/// «будто у неё нет моей памяти». Резюме пишет Claude или Codex на компьютере пользователя, поэтому запускаем
/// его там, где пользователь обычно с ним работает: в этой папке лежат CLAUDE.md / AGENTS.md, а Claude ещё
/// подтягивает память проекта (~/.claude/projects/<папка>/memory/MEMORY.md).
/// Выбор: проект Claude Code, чья память обновлялась последней; сама папка - из поля "cwd" его последнего
/// разговора. Переопределить - переменная окружения INSAPP_MEET_MEMORY_DIR. Не нашли - None (домашняя папка).
pub(crate) fn summary_memory_workdir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("INSAPP_MEET_MEMORY_DIR") {
        let p = PathBuf::from(dir);
        if p.is_dir() {
            return Some(p);
        }
    }
    let projects = dirs::home_dir()?.join(".claude").join("projects");
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for e in std::fs::read_dir(&projects).ok()?.flatten() {
        let mem = e.path().join("memory").join("MEMORY.md");
        if let Some(mt) = std::fs::metadata(&mem).ok().and_then(|m| m.modified().ok()) {
            if best.as_ref().map_or(true, |(b, _)| mt > *b) {
                best = Some((mt, e.path()));
            }
        }
    }
    let (_, project) = best?;
    let mut sessions: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(&project)
        .ok()?
        .flatten()
        .filter(|e| e.path().extension().map_or(false, |x| x == "jsonl"))
        .filter_map(|e| e.metadata().ok().and_then(|m| m.modified().ok()).map(|t| (t, e.path())))
        .collect();
    sessions.sort_by(|a, b| b.0.cmp(&a.0));
    sessions
        .into_iter()
        .take(5)
        .filter_map(|(_, f)| cwd_of_session(&f))
        .find(|p| p.is_dir())
}

/// Папка, из которой шёл разговор Claude Code (поле "cwd" в первых строках файла разговора).
fn cwd_of_session(file: &std::path::Path) -> Option<PathBuf> {
    use std::io::{BufRead, BufReader};
    let f = std::fs::File::open(file).ok()?;
    BufReader::new(f)
        .lines()
        .take(50)
        .map_while(Result::ok)
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(&l).ok())
        .find_map(|v| v.get("cwd").and_then(|c| c.as_str()).map(PathBuf::from))
}

/// Одна попытка запуска CLI резюме.
#[derive(Clone)]
pub(crate) struct CliAttempt {
    cmd: String,
    pub(crate) args: Vec<String>,
    /// Папка запуска: None - как у приложения.
    cwd: Option<PathBuf>,
    pub(crate) label: &'static str,
    /// Запуск с памятью пользователя - после него сверка имён и терминов по памяти.
    with_memory: bool,
}

/// Попытки запуска: сначала «с памятью пользователя», при быстром отказе - прежний режим без неё.
pub(crate) fn summary_attempts(settings: &AiSummarySettings, transcript_dir: &str, memory_dir: Option<PathBuf>) -> Vec<CliAttempt> {
    let home_or_memory = memory_dir.or_else(dirs::home_dir);
    let model = settings.model.trim().to_string();
    let with_model = |mut a: Vec<String>| {
        if !model.is_empty() {
            a.push("--model".to_string());
            a.push(model.clone());
        }
        a
    };
    match settings.provider.as_str() {
        // claude: --print отдаёт ответ в stdout вместо интерактивного чата.
        "claude" => {
            // С памятью: личные настройки пользователя (--setting-sources user) дают его CLAUDE.md и память
            // проекта в папке запуска. Хуки и MCP-серверы пользователя резюме не нужны: хуки выключаем,
            // MCP - пустым списком (иначе, например, Telegram-сервер занимал бы базу сессии).
            let memory = with_model(vec![
                "--print".to_string(),
                "--setting-sources".to_string(),
                "user".to_string(),
                "--settings".to_string(),
                r#"{"disableAllHooks":true}"#.to_string(),
                "--strict-mcp-config".to_string(),
                "--mcp-config".to_string(),
                r#"{"mcpServers":{}}"#.to_string(),
                "--permission-mode".to_string(),
                "bypassPermissions".to_string(),
                "--add-dir".to_string(),
                transcript_dir.to_string(),
                "--allowedTools".to_string(),
                "Read".to_string(),
            ]);
            // Прежний режим: --setting-sources=project,local ОБЯЗАТЕЛЕН - личные настройки пользователя
            // (~/.claude/settings.json) могут содержать правила, которые новые версии CLI считают
            // некорректными; тогда claude падает ещё до работы. Подписки это не касается.
            let plain = with_model(vec![
                "--print".to_string(),
                "--setting-sources".to_string(),
                "project,local".to_string(),
                "--permission-mode".to_string(),
                "bypassPermissions".to_string(),
                "--add-dir".to_string(),
                transcript_dir.to_string(),
                "--allowedTools".to_string(),
                "Read".to_string(),
            ]);
            vec![
                CliAttempt { cmd: settings.command.clone(), args: memory, cwd: home_or_memory, label: "с памятью", with_memory: true },
                CliAttempt { cmd: settings.command.clone(), args: plain, cwd: None, label: "без памяти", with_memory: false },
            ]
        }
        // codex: exec - неинтерактивный режим. ~/.codex/AGENTS.md он читает сам, AGENTS.md проекта - из папки
        // запуска; вне git-репозитория без --skip-git-repo-check codex exec отказывается работать.
        "codex" => vec![
            CliAttempt {
                cmd: settings.command.clone(),
                args: vec!["exec".to_string(), "--skip-git-repo-check".to_string()],
                cwd: home_or_memory,
                label: "с памятью",
                with_memory: true,
            },
            CliAttempt { cmd: settings.command.clone(), args: vec!["exec".to_string()], cwd: None, label: "без памяти", with_memory: false },
        ],
        _ => vec![CliAttempt { cmd: settings.command.clone(), args: settings.args.clone(), cwd: None, label: "свой инструмент", with_memory: false }],
    }
}

/// Вторым проходом - сверка имён и терминов по памяти пользователя.
/// В одном большом запросе (протокол по длинной расшифровке) модель правила написание через раз; отдельная короткая
/// просьба «исправь написание по памяти, больше ничего не меняй» правит стабильно (30.09, встреча по продажам 29.09:
/// «Памбаду» -> Пампаду, InSmart -> Inssmart, «Гроз КВ» -> gross КВ, «Инсап Рейд» -> net-маржа).
const SPELLING_PROMPT: &str = "Ниже протокол встречи. Расшифровка делалась на слух, поэтому имена людей, названия компаний, \
партнёров, продуктов и термины могли исказиться. Сверь каждое такое название с твоей памятью и инструкциями \
(CLAUDE.md, AGENTS.md, память проекта, списки правильного написания) и исправь написание. Больше ничего не меняй: \
ни слова, ни структуру, ни форматирование. Выведи исправленный протокол целиком между строками <<<ПРОТОКОЛ \
и ПРОТОКОЛ>>>, без вступления и пояснений.\n\n";

/// Исправленный протокол - или прежний, если сверка не удалась или ответ подозрительно другой по длине.
/// `glossary` - словарь встречи (правильно ← как исказило распознавание), `left` - искажения, которые после первой
/// сверки ещё остались в протоколе (тогда просим исправить именно их).
async fn fix_spelling_by_memory(
    a: &CliAttempt,
    protocol: &str,
    track_pid: bool,
    glossary: &str,
    speakers: &str,
    left: &[String],
) -> String {
    let mut extra = String::new();
    if !glossary.trim().is_empty() {
        extra.push_str(&format!(
            "Словарь этой встречи - имена и названия, которые распознавание исказило (правильно ← как распознано). \
             Пиши их только в правильном написании и склоняй по-русски («с Сергеем», «к Сергею»):\n{}\n\n",
            glossary.trim()
        ));
    }
    if !speakers.trim().is_empty() {
        extra.push_str(&format!(
            "Кто есть кто среди собеседников - узнано по разговору. Где в протоколе участник назван «Собеседник N», \
             пиши его имя:\n{}\n\n",
            speakers.trim()
        ));
    }
    if !left.is_empty() {
        extra.push_str(&format!("В протоколе остались искажения - исправь их по словарю: {}.\n\n", left.join(", ")));
    }
    let prompt = format!("{}{}{}", SPELLING_PROMPT, extra, protocol);
    match run_cli_attempt(a, &prompt, track_pid).await {
        Ok(answer) => {
            // Берём только текст между метками: модель любит добавить «Исправленный протокол (...):» сверху.
            let Some(fixed) = between_markers(&answer) else {
                log::warn!("[ai-summary] сверка по памяти ответила без меток - оставляю исходный протокол");
                return protocol.to_string();
            };
            let (was, now) = (protocol.chars().count() as f64, fixed.chars().count() as f64);
            if now >= was * 0.8 && now <= was * 1.2 {
                fixed
            } else {
                log::warn!("[ai-summary] сверка по памяти вернула текст другой длины ({} -> {}) - оставляю исходный", was, now);
                protocol.to_string()
            }
        }
        Err(e) => {
            log::warn!("[ai-summary] сверка по памяти не удалась: {} - оставляю исходный протокол", e);
            protocol.to_string()
        }
    }
}

/// Исправить написание в готовом резюме по словарю («Исправить везде»): тот же проход, что сверка после резюме -
/// сначала с памятью пользователя, если искажения остались - без неё. Возвращает исправленный протокол (или прежний).
pub(crate) async fn fix_summary_terms(
    settings: &AiSummarySettings,
    markdown: &str,
    glossary: &crate::meeting_glossary::MeetingGlossary,
) -> String {
    let matcher = glossary.matcher();
    let lines = glossary.prompt_lines();
    let mut text = markdown.to_string();
    for a in summary_attempts(settings, &std::env::temp_dir().to_string_lossy(), summary_memory_workdir()) {
        let left: Vec<String> =
            matcher.found(&text).into_iter().map(|(right, w)| format!("«{}» -> {}", w, right)).collect();
        if left.is_empty() {
            break;
        }
        text = fix_spelling_by_memory(&a, &text, false, &lines, "", &left).await;
    }
    text
}

/// Текст между строками <<<ПРОТОКОЛ и ПРОТОКОЛ>>> (без самих меток); None - меток нет или внутри пусто.
fn between_markers(answer: &str) -> Option<String> {
    let start = answer.find("<<<ПРОТОКОЛ")? + "<<<ПРОТОКОЛ".len();
    let end = answer[start..].rfind("ПРОТОКОЛ>>>")? + start;
    let text = answer[start..end].trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// Запустить CLI неинтерактивно и получить markdown резюме из stdout.
///
/// Словарь встречи (meeting_glossary, 19.11.2026) приходит будущим значением: первый проход резюме его не ждёт
/// (словарь в внимательном режиме собирается ~2 минуты - резюме опоздало бы на столько же), а сверка написания после
/// резюме берёт его: имена и названия - как в словаре, «Собеседник N» - по имени, если его узнали по разговору.
async fn run_cli_once<G>(
    settings: &AiSummarySettings,
    transcript_path: &PathBuf,
    title: &str,
    track_pid: bool,
    glossary: G,
) -> Result<(String, Vec<crate::meeting_glossary::SpeakerGuess>), String>
where
    G: std::future::Future<Output = crate::meeting_glossary::MeetingGlossary>,
{
    let prompt = format!(
        "{}\n\nРЕЖИМ: резюме делается в фоне, собеседника нет. Выведи ТОЛЬКО готовый протокол - \
         без вопросов, предложений правок и фраз вроде «готов доработать».\n\n\
         ПАМЯТЬ: расшифровка сделана на слух и искажает имена людей, названия компаний, партнёров, продуктов \
         и термины - даже написанные латиницей. Сверь каждое такое название с твоей памятью и инструкциями \
         (CLAUDE.md, AGENTS.md, память проекта, в том числе списки правильного написания) и пиши как там; \
         если там их нет - восстанавливай по смыслу. Одно и то же имя пиши везде одинаково и склоняй по-русски. \
         Правила из памяти о формате ответов в чате к протоколу не относятся: формат задаёт этот запрос.\n\n\
         СОБЕСЕДНИКИ: часть участников в расшифровке подписана «Собеседник N». Если по разговору ясно, как зовут \
         такого участника (к нему обращаются по имени, и отвечает именно он, или он сам представился), в протоколе \
         называй его по имени, а после протокола добавь отдельной строкой \
         <<<СОБЕСЕДНИКИ {{\"Собеседник 1\": \"Имя\"}} СОБЕСЕДНИКИ>>>. Если сомневаешься - не указывай; если никого - {{}}.",
        settings
            .prompt_template
            .replace("{title}", title)
            .replace("{file}", &transcript_path.to_string_lossy())
            .replace("{output}", "")
    );
    let dir = transcript_path
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();

    let attempts = summary_attempts(settings, &dir, summary_memory_workdir());
    let mut last_err = String::from("не удалось запустить инструмент резюме");
    let mut done: Option<(usize, String)> = None;
    for (i, a) in attempts.iter().enumerate() {
        let started = std::time::Instant::now();
        match run_cli_attempt(a, &prompt, track_pid).await {
            Ok(text) => {
                log::info!(
                    "[ai-summary] резюме готово ({}, папка {})",
                    a.label,
                    a.cwd.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "приложения".to_string())
                );
                done = Some((i, text));
                break;
            }
            Err(e) => {
                // Повторяем без памяти только быстрый отказ (например, CLI не принял личные настройки).
                // Вход в Claude и 12-минутный лимит повтором не лечатся.
                let retry = i + 1 < attempts.len()
                    && started.elapsed() < std::time::Duration::from_secs(90)
                    && e != AUTH_ERROR
                    && !e.starts_with("обработка заняла");
                log::warn!("[ai-summary] попытка «{}» не удалась: {}{}", a.label, e, if retry { " - повторяю" } else { "" });
                last_err = e;
                if !retry {
                    break;
                }
            }
        }
    }
    let Some((i, answer)) = done else {
        return Err(last_err);
    };
    // Кого резюме узнало по разговору - блок после протокола; в протокол он не идёт.
    let (text, found) = crate::meeting_glossary::take_speakers(&answer);
    if !found.is_empty() {
        log::info!(
            "[ai-summary] собеседники по разговору: {}",
            found.iter().map(|s| format!("{} - {}", s.label, s.name)).collect::<Vec<_>>().join(", ")
        );
    }
    let a = &attempts[i];
    let mut glossary = glossary.await;
    glossary.speakers = found.clone();
    if !a.with_memory && glossary.is_empty() && glossary.speakers.is_empty() {
        return Ok((text, found));
    }
    let lines = glossary.prompt_lines();
    let speakers = glossary.speaker_lines();
    let mut text = fix_spelling_by_memory(a, &text, track_pid, &lines, &speakers, &[]).await;
    // Проверка по словарю: искажение осталось - ещё одна сверка, с перечнем оставшегося.
    let matcher = glossary.matcher();
    let left: Vec<String> =
        matcher.found(&text).into_iter().map(|(right, w)| format!("«{}» -> {}", w, right)).collect();
    if !left.is_empty() {
        log::info!("[ai-summary] в протоколе после сверки остались искажения из словаря: {}", left.len());
        text = fix_spelling_by_memory(a, &text, track_pid, &lines, &speakers, &left).await;
        let after = matcher.found(&text).len();
        if after > 0 {
            log::warn!("[ai-summary] искажений из словаря в протоколе осталось: {}", after);
        }
    }
    Ok((text, found))
}

/// Один запуск CLI: промпт во входной поток, ответ - из stdout.
pub(crate) async fn run_cli_attempt(a: &CliAttempt, prompt: &str, track_pid: bool) -> Result<String, String> {
    let cmd = &a.cmd;
    // Промпт передаём ЧЕРЕЗ ВХОДНОЙ ПОТОК, а не аргументом: он многострочный,
    // и как аргумент обрезался - CLI отвечал «нет входных данных».
    use tokio::io::AsyncWriteExt;
    let mut command = tokio::process::Command::new(cmd);
    command
        .args(&a.args)
        .env("PATH", crate::pty_terminal::enriched_path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        // По истечении 12 минут ожидание бросается - вместе с ним снимаем и процесс,
        // иначе зависший CLI так и висел бы в фоне.
        .kill_on_drop(true);
    if let Some(dir) = &a.cwd {
        command.current_dir(dir);
    }
    let mut child = command.spawn().map_err(|e| format!("не запустить {}: {}", cmd, e))?;
    // Запоминаем процесс - чтобы кнопка «Остановить» пакетной генерации могла
    // снять его сразу. Одиночные фоновые задания сюда не пишем: иначе «Остановить»
    // в окне «Резюме для всех» снимало бы чужой процесс.
    if track_pid {
        if let Some(pid) = child.id() {
            CURRENT_CHILD_PID.store(pid, std::sync::atomic::Ordering::Relaxed);
        }
    }

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(prompt.as_bytes()).await;
        let _ = stdin.shutdown().await; // закрываем поток - иначе CLI ждёт продолжения
    }

    // Ограничение по времени на ОДНУ встречу.
    //
    // Без него зависший процесс держит всю очередь бесконечно: пользователь
    // видит крутилку и не понимает, идёт работа или всё умерло. 12 минут - с
    // большим запасом даже для длинной встречи (обычная укладывается в 1-3).
    // По истечении срока процесс снимаем и отдаём внятную ошибку - встречу
    // можно повторить кнопкой «Повторить».
    let out = match tokio::time::timeout(
        std::time::Duration::from_secs(12 * 60),
        child.wait_with_output(),
    )
    .await
    {
        Ok(res) => {
            if track_pid {
                CURRENT_CHILD_PID.store(0, std::sync::atomic::Ordering::Relaxed);
            }
            res.map_err(|e| format!("ошибка выполнения {}: {}", cmd, e))?
        }
        Err(_) => {
            if track_pid {
                CURRENT_CHILD_PID.store(0, std::sync::atomic::Ordering::Relaxed);
            }
            return Err("обработка заняла больше 12 минут и была остановлена".to_string());
        }
    };

    if !out.status.success() {
        // CLI часто пишет причину в обычный вывод, а не в поток ошибок - берём оба.
        let msg = format!(
            "{} {}",
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        );
        if is_auth_error(&msg) {
            return Err(AUTH_ERROR.to_string());
        }
        return Err(format!("{} вернул ошибку: {}", cmd, msg.trim().chars().take(200).collect::<String>()));
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() {
        return Err("пустой ответ модели".to_string());
    }
    Ok(text)
}

/// Создать резюме для списка встреч по очереди.
/// Прогресс шлётся событием "bulk-summary-progress", финал - "bulk-summary-done".
#[tauri::command]
pub async fn ai_summary_run_batch<R: Runtime>(
    app: tauri::AppHandle<R>,
    state: State<'_, AppState>,
    meeting_ids: Vec<String>,
) -> Result<serde_json::Value, String> {
    if meeting_ids.is_empty() {
        return Err("Не выбрано ни одной встречи".to_string());
    }
    let pool = state.db_manager.pool().clone();
    let settings = load_ai_settings(&pool).await;

    // Проверяем, что инструмент вообще установлен - иначе бессмысленно
    // гонять цикл и сыпать одинаковыми ошибками.
    if which::which_in(&settings.command, Some(crate::pty_terminal::enriched_path()), std::env::current_dir().ok().unwrap_or_default()).is_err()
        && !std::path::Path::new(&settings.command).exists()
    {
        return Err(format!(
            "Не найден инструмент «{}». Проверь настройки AI-резюме.",
            settings.command
        ));
    }
    // Вход в Claude истёк - сразу говорим об этом, а не гоним очередь, где каждая
    // встреча упадёт с той же ошибкой.
    if settings.provider == "claude" {
        if let Some(cli) = resolve_cli(&settings.command) {
            if claude_logged_in(&cli).await == Some(false) {
                return Err(AUTH_ERROR.to_string());
            }
        }
    }

    let total = meeting_ids.len();
    let app_bg = app.clone();
    BATCH_CANCEL.store(false, std::sync::atomic::Ordering::Relaxed);
    BATCH_RUNNING.store(true, std::sync::atomic::Ordering::Relaxed);

    // Готовим состояние очереди заранее - чтобы окно, открытое посреди работы,
    // сразу показало полный список встреч, а не пустоту.
    {
        let mut items = Vec::with_capacity(meeting_ids.len());
        for id in &meeting_ids {
            let title: String = sqlx::query_as::<_, (String,)>("SELECT title FROM meetings WHERE id = ?")
                .bind(id)
                .fetch_optional(&pool)
                .await
                .ok()
                .flatten()
                .map(|(t,)| t)
                .unwrap_or_default();
            items.push(BatchItem { id: id.clone(), title, state: "wait".to_string(), error: None });
        }
        if let Ok(mut g) = BATCH_STATE.lock() {
            *g = Some(BatchState { total, items, ..Default::default() });
        }
    }

    tauri::async_runtime::spawn(async move {
        let mut done = 0usize;
        let mut failed = 0usize;
        for id in meeting_ids {
            if BATCH_CANCEL.load(std::sync::atomic::Ordering::Relaxed) {
                log::info!("[bulk-summary] остановлено пользователем на {} из {}", done, total);
                break;
            }
            // Сообщаем, за какую встречу взялись - окно показывает её как «идёт».
            let started_title: String =
                sqlx::query_as::<_, (String,)>("SELECT title FROM meetings WHERE id = ?")
                    .bind(&id)
                    .fetch_optional(&pool)
                    .await
                    .ok()
                    .flatten()
                    .map(|(t,)| t)
                    .unwrap_or_default();
            // Фиксируем в состоянии, за какую встречу взялись и когда - от этого
            // окно считает «идёт N секунд» и плавный рост полосы даже после
            // сворачивания и повторного открытия.
            {
                let id_c = id.clone();
                let title_c = started_title.clone();
                batch_state_set(move |st| {
                    st.current_id = Some(id_c.clone());
                    st.current_title = Some(title_c);
                    st.current_started_ms = Some(now_ms());
                    if let Some(item) = st.items.iter_mut().find(|i| i.id == id_c) {
                        item.state = "running".to_string();
                    }
                });
            }

            let _ = app_bg.emit(
                "bulk-summary-started",
                serde_json::json!({ "meeting_id": id, "title": started_title, "done": done, "total": total }),
            );

            // Словарь встречи - как у фонового резюме: параллельно с первым проходом, для сверки написания.
            let glossary = glossary_future(&pool, &id, &settings);
            let (ok, title, error) = match prepare_transcript_file(&app_bg, &pool, &id).await {
                Ok((file, title)) => match run_cli_once(&settings, &file, &title, true, glossary).await {
                    Ok((markdown, speakers)) => {
                        if name_speakers(&app_bg, &pool, &id, speakers).await > 0 {
                            crate::transcript_polish::upload_polished(&pool, &id).await;
                        }
                        let saved = save_summary_markdown(&app_bg, &pool, &id, &markdown).await;
                        let _ = std::fs::remove_file(&file);
                        match saved {
                            Ok(()) => (true, title, None),
                            Err(e) => (false, title, Some(e)),
                        }
                    }
                    Err(e) => {
                        let _ = std::fs::remove_file(&file);
                        (false, title, Some(e))
                    }
                },
                Err(e) => (false, String::new(), Some(e)),
            };

            done += 1;
            if !ok {
                failed += 1;
                log::warn!("[bulk-summary] {} - ошибка: {:?}", id, error);
            }
            {
                let id_c = id.clone();
                let err_c = error.clone();
                batch_state_set(move |st| {
                    st.done = done;
                    st.failed = failed;
                    st.current_id = None;
                    st.current_title = None;
                    st.current_started_ms = None;
                    if let Some(item) = st.items.iter_mut().find(|i| i.id == id_c) {
                        item.state = if ok { "done".to_string() } else { "error".to_string() };
                        item.error = err_c;
                    }
                });
            }

            let _ = app_bg.emit(
                "bulk-summary-progress",
                BatchProgress { done, total, meeting_id: id.clone(), title, ok, error },
            );
        }
        BATCH_RUNNING.store(false, std::sync::atomic::Ordering::Relaxed);
        let cancelled = BATCH_CANCEL.load(std::sync::atomic::Ordering::Relaxed);
        batch_state_set(move |st| {
            st.finished = true;
            st.cancelled = cancelled;
            st.current_id = None;
            st.current_title = None;
            st.current_started_ms = None;
        });
        let _ = app_bg.emit(
            "bulk-summary-done",
            serde_json::json!({ "total": total, "done": done, "failed": failed, "cancelled": cancelled }),
        );
        log::info!("[bulk-summary] готово: {} из {}", total - failed, total);
    });

    Ok(serde_json::json!({ "started": total }))
}

/// Записать готовое резюме встречи в базу (пакетный режим).
/// Тот же формат, что и при ручном сохранении: summary_processes + result-json.
async fn save_summary_markdown<R: Runtime>(
    app: &tauri::AppHandle<R>,
    pool: &SqlitePool,
    meeting_id: &str,
    markdown: &str,
) -> Result<(), String> {
    store_summary_markdown(pool, meeting_id, markdown).await?;
    let _ = app.emit("summary-updated", serde_json::json!({ "meeting_id": meeting_id }));
    Ok(())
}

/// Сохранить резюме и отправить его на сервер - без окна приложения (examples/resummarize.rs).
pub async fn store_summary_markdown(pool: &SqlitePool, meeting_id: &str, markdown: &str) -> Result<(), String> {
    let now = chrono::Utc::now().to_rfc3339();
    let result_json = serde_json::json!({
        "markdown": markdown,
        "format": "markdown",
        "source": "ai_batch",
        "sync_status": "pending",
        "synced_at": &now,
    })
    .to_string();

    sqlx::query(
        "INSERT INTO summary_processes (meeting_id, status, created_at, updated_at, result)
         VALUES (?, 'completed', ?, ?, ?)
         ON CONFLICT(meeting_id) DO UPDATE SET
            status = 'completed',
            updated_at = excluded.updated_at,
            result = excluded.result",
    )
    .bind(meeting_id)
    .bind(&now)
    .bind(&now)
    .bind(&result_json)
    .execute(pool)
    .await
    .map_err(|e| format!("не сохранить резюме: {}", e))?;

    // ОТПРАВКА РЕЗЮМЕ НА СЕРВЕР.
    //
    // Резюме - отдельная сущность (kind = "summary"), а не часть транскрипта:
    // раньше здесь вызывалась выгрузка встречи, которая шлёт только расшифровку,
    // поэтому по ссылке «Поделиться» резюме не появлялось.
    // Уважаем «только локально»: помеченные встречи не отправляем.
    let locally_only = crate::database::repositories::meeting::MeetingsRepository::get_cloud_opt_out(pool, meeting_id)
        .await
        .unwrap_or(false);

    if !locally_only {
        let settings = crate::insapp_server::load_settings(pool).await;
        let api_key = crate::insapp_server::get_api_key();
        let title: String = sqlx::query_as::<_, (String,)>("SELECT title FROM meetings WHERE id = ?")
            .bind(meeting_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()
            .map(|(t,)| t)
            .unwrap_or_else(|| "Встреча".to_string());

        let st = crate::insapp_server_commands::sync_summary_to_server(
            pool, meeting_id, &title, &settings, &api_key,
        )
        .await;
        log::info!("[bulk-summary] отправка резюме {}: {}", meeting_id, st);
    }
    Ok(())
}

/// Пересобрать резюме встречи без окна приложения - тем же запуском, что фоновое задание (после ручной правки
/// имён участников в базе, 20.10.2026). Возвращает новое резюме; оно уже сохранено и отправлено на сервер.
pub async fn summarize_headless(pool: &SqlitePool, meeting_id: &str) -> Result<String, String> {
    let settings = load_ai_settings(pool).await;
    // Словарь - параллельно с первым проходом резюме, как в фоновом задании.
    let handle = {
        let (pool, mid, settings) = (pool.clone(), meeting_id.to_string(), settings.clone());
        tauri::async_runtime::spawn(async move { crate::meeting_glossary::prepare(&pool, &mid, &settings).await })
    };
    let glossary = async move { handle.await.unwrap_or_default() };
    let markdown = summary_markdown_headless(pool, meeting_id, glossary).await?;
    store_summary_markdown(pool, meeting_id, &markdown).await?;
    Ok(markdown)
}

/// Резюме встречи текстом - тем же запуском, но без сохранения и отправки (examples/quality_try.rs: проверка
/// качества на копии базы).
pub async fn summary_markdown_headless<G>(pool: &SqlitePool, meeting_id: &str, glossary: G) -> Result<String, String>
where
    G: std::future::Future<Output = crate::meeting_glossary::MeetingGlossary>,
{
    let settings = load_ai_settings(pool).await;
    let dir = std::env::temp_dir().join("insapp-meet-summary");
    let (file, title) = prepare_transcript_file_in(&dir, pool, meeting_id).await?;
    let result = run_cli_once(&settings, &file, &title, false, glossary).await;
    let _ = std::fs::remove_file(&file);
    let (markdown, speakers) = result?;
    let g = crate::meeting_glossary::MeetingGlossary { terms: Vec::new(), speakers };
    crate::meeting_glossary::apply_speakers(pool, meeting_id, &g).await;
    Ok(markdown)
}

// ------------------------------------------------------------
// Проверки фоновых резюме (без настоящего Claude: вместо него - заглушка-скрипт,
// который пишет, с чем его запустили, и отвечает как CLI).
// Запуск: cargo test --lib summary_job_tests
// ------------------------------------------------------------
#[cfg(test)]
mod summary_job_tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("insapp-summary-test-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Скрипт-заглушка вместо claude.
    fn fake_cli(dir: &std::path::Path, body: &str) -> PathBuf {
        let p = dir.join("fake-claude");
        std::fs::write(&p, format!("#!/bin/bash\n{}\n", body)).unwrap();
        std::process::Command::new("chmod").args(["+x", p.to_str().unwrap()]).status().unwrap();
        p
    }

    fn settings_for(cli: &std::path::Path) -> AiSummarySettings {
        AiSummarySettings { provider: "claude".into(), command: cli.to_string_lossy().to_string(), ..Default::default() }
    }

    #[test]
    fn real_cli_expired_login_text_is_auth_error() {
        // Дословный ответ claude 2.1.x, когда вход истёк (снят 23.09.2026).
        assert!(is_auth_error("Failed to authenticate: OAuth session expired and could not be refreshed"));
        assert!(is_auth_error("Not logged in · Please run /login"));
        assert!(!is_auth_error("# Протокол встречи\n## Итоги\n- решили запускать витрину"));
    }

    #[test]
    fn default_model_is_latest_sonnet_and_auto_is_off() {
        let s = AiSummarySettings::default();
        assert_eq!(s.model, "sonnet");
        assert!(!s.auto_summary);
        // Старые сохранённые настройки (без новых полей) читаются с теми же значениями.
        let old = r#"{"provider":"claude","command":"claude","args":[],"format":"markdown","prompt_template":"x","use_print_mode":true}"#;
        let s: AiSummarySettings = serde_json::from_str(old).unwrap();
        assert_eq!(s.model, "sonnet");
        assert!(!s.auto_summary);
    }

    #[test]
    fn unreadable_settings_keep_auto_summary() {
        // Поле другого вида ломало разбор целиком - галочка авто-резюме становилась снятой.
        let broken = r#"{"provider":"claude","args":"oops","auto_summary":true,"model":"opus"}"#;
        let s = parse_ai_settings(broken);
        assert!(s.auto_summary);
        assert_eq!(s.model, "opus");
        assert_eq!(s.provider, "claude");
        let ok = r#"{"provider":"claude","command":"claude","args":[],"format":"markdown","prompt_template":"x","use_print_mode":true,"auto_summary":true}"#;
        assert!(parse_ai_settings(ok).auto_summary);
    }

    #[tokio::test]
    async fn background_run_passes_sonnet_and_returns_protocol() {
        let dir = temp_dir("ok");
        let cli = fake_cli(
            &dir,
            &format!(
                r#"n=$(ls "{d}"/prompt*.txt 2>/dev/null | wc -l | tr -d ' '); printf '%s\n' "$@" > "{d}/args$n.txt"; cat > "{d}/prompt$n.txt"; echo '# Протокол'; echo '- итог встречи'"#,
                d = dir.display()
            ),
        );
        let transcript = dir.join("transcript.txt");
        std::fs::write(&transcript, "Geo: привет").unwrap();

        let out = run_cli_once(&settings_for(&cli), &transcript, "Синк с продуктом", false, std::future::ready(Default::default())).await.unwrap().0;
        assert_eq!(out, "# Протокол\n- итог встречи");

        let args: Vec<String> = std::fs::read_to_string(dir.join("args0.txt")).unwrap().lines().map(String::from).collect();
        assert!(args.contains(&"--print".to_string()), "нет --print: {:?}", args);
        let i = args.iter().position(|a| a == "--model").expect("нет --model");
        assert_eq!(args[i + 1], "sonnet");

        // Второй вызов - сверка имён и терминов по памяти: в нём сам протокол и просьба ничего больше не менять.
        let check = std::fs::read_to_string(dir.join("prompt1.txt")).expect("нет сверки по памяти");
        assert!(check.contains("Больше ничего не меняй") && check.contains("- итог встречи"));

        let prompt = std::fs::read_to_string(dir.join("prompt0.txt")).unwrap();
        // Название встречи идёт в Claude первой строкой файла расшифровки (prepare_transcript_file),
        // в самом промпте его нет - проверяем путь к файлу.
        assert!(prompt.contains(&transcript.to_string_lossy().to_string()), "в промпте нет пути к расшифровке");
        assert!(prompt.contains("РЕЖИМ: резюме делается в фоне"));
        assert_eq!(CURRENT_CHILD_PID.load(std::sync::atomic::Ordering::Relaxed), 0, "фоновое задание не должно занимать кнопку «Остановить» пакета");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Резюме с памятью пользователя: личные настройки Claude (его CLAUDE.md и память проекта в папке
    /// запуска), без хуков и MCP-серверов; в промпте - правило писать имена и термины по памяти.
    #[tokio::test]
    async fn summary_runs_with_user_memory_in_memory_dir() {
        let dir = temp_dir("mem");
        let mem = dir.join("проект с памятью");
        std::fs::create_dir_all(&mem).unwrap();
        let cli = fake_cli(
            &dir,
            &format!(
                r#"printf '%s\n' "$@" > "{d}/args.txt"; pwd > "{d}/pwd.txt"; cat > "{d}/prompt.txt"; echo '# Протокол'"#,
                d = dir.display()
            ),
        );
        let transcript = dir.join("transcript.txt");
        std::fs::write(&transcript, "Вы: привет").unwrap();

        let attempts = summary_attempts(&settings_for(&cli), &dir.to_string_lossy(), Some(mem.clone()));
        assert_eq!(attempts.len(), 2);
        let prompt = "протокол ПАМЯТЬ";
        let out = run_cli_attempt(&attempts[0], prompt, false).await.unwrap();
        assert_eq!(out, "# Протокол");

        let args: Vec<String> = std::fs::read_to_string(dir.join("args.txt")).unwrap().lines().map(String::from).collect();
        let i = args.iter().position(|a| a == "--setting-sources").unwrap();
        assert_eq!(args[i + 1], "user", "личные настройки (память) должны подключаться: {:?}", args);
        assert!(args.contains(&"--strict-mcp-config".to_string()), "MCP-серверы пользователя резюме не нужны: {:?}", args);
        assert!(args.iter().any(|a| a.contains("disableAllHooks")), "хуки пользователя должны быть выключены: {:?}", args);
        let pwd = std::fs::read_to_string(dir.join("pwd.txt")).unwrap();
        assert_eq!(std::fs::canonicalize(pwd.trim()).unwrap(), std::fs::canonicalize(&mem).unwrap(), "запуск должен идти из папки памяти");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Если CLI не принял личные настройки и сразу упал - резюме всё равно делается прежним способом.
    #[tokio::test]
    async fn broken_user_settings_fall_back_to_plain_run() {
        let dir = temp_dir("fallback");
        let cli = fake_cli(
            &dir,
            &format!(
                r#"cat > /dev/null; for a in "$@"; do if [ "$a" = "user" ]; then echo "Invalid settings: permissions.allow"; exit 1; fi; done; printf '%s\n' "$@" > "{d}/args.txt"; echo '# Протокол без памяти'"#,
                d = dir.display()
            ),
        );
        let transcript = dir.join("transcript.txt");
        std::fs::write(&transcript, "Вы: привет").unwrap();
        let out = run_cli_once(&settings_for(&cli), &transcript, "t", false, std::future::ready(Default::default())).await.unwrap().0;
        assert_eq!(out, "# Протокол без памяти");
        let args = std::fs::read_to_string(dir.join("args.txt")).unwrap();
        assert!(args.contains("project,local"), "второй запуск - прежний режим: {}", args);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Сверка по памяти ответила чем-то другим (обрезала, раздула) - оставляем исходный протокол.
    #[tokio::test]
    async fn broken_spelling_pass_keeps_original_protocol() {
        let dir = temp_dir("spell");
        let cli = fake_cli(
            &dir,
            r#"p=$(cat); case "$p" in *"Больше ничего не меняй"*) echo 'ок, вот'; echo '<<<ПРОТОКОЛ'; echo 'ок'; echo 'ПРОТОКОЛ>>>';; *) echo '# Протокол встречи'; echo '- Памбаду даёт вдвое больше трафика';; esac"#,
        );
        let transcript = dir.join("transcript.txt");
        std::fs::write(&transcript, "Вы: привет").unwrap();
        let out = run_cli_once(&settings_for(&cli), &transcript, "t", false, std::future::ready(Default::default())).await.unwrap().0;
        assert_eq!(out, "# Протокол встречи\n- Памбаду даёт вдвое больше трафика");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Сверка по памяти: вступление модели отрезается, берётся только протокол между метками.
    #[tokio::test]
    async fn spelling_pass_takes_text_between_markers() {
        let dir = temp_dir("markers");
        let cli = fake_cli(
            &dir,
            r#"p=$(cat); case "$p" in *"Больше ничего не меняй"*) echo 'Исправленный протокол (Пампаду вместо Памбаду):'; echo; echo '<<<ПРОТОКОЛ'; echo '# Протокол встречи'; echo '- Пампаду даёт вдвое больше трафика'; echo 'ПРОТОКОЛ>>>';; *) echo '# Протокол встречи'; echo '- Памбаду даёт вдвое больше трафика';; esac"#,
        );
        let transcript = dir.join("transcript.txt");
        std::fs::write(&transcript, "Вы: привет").unwrap();
        let out = run_cli_once(&settings_for(&cli), &transcript, "t", false, std::future::ready(Default::default())).await.unwrap().0;
        assert_eq!(out, "# Протокол встречи\n- Пампаду даёт вдвое больше трафика");
        assert_eq!(between_markers("без меток"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prompt_asks_to_spell_names_by_memory() {
        // Правило добавляется к любому шаблону промпта, в том числе сохранённому у пользователя раньше.
        let src = include_str!("pty_terminal_commands.rs");
        assert!(src.contains("ПАМЯТЬ: расшифровка сделана на слух"));
    }

    #[tokio::test]
    async fn expired_login_becomes_auth_error() {
        let dir = temp_dir("auth");
        let cli = fake_cli(&dir, r#"cat > /dev/null; echo "Failed to authenticate: OAuth session expired and could not be refreshed"; exit 1"#);
        let transcript = dir.join("t.txt");
        std::fs::write(&transcript, "x").unwrap();
        let err = run_cli_once(&settings_for(&cli), &transcript, "t", false, std::future::ready(Default::default())).await.unwrap_err();
        assert_eq!(err, AUTH_ERROR);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn other_failure_is_not_auth_error() {
        let dir = temp_dir("fail");
        let cli = fake_cli(&dir, r#"cat > /dev/null; echo "API Error: 529 overloaded" >&2; exit 1"#);
        let transcript = dir.join("t.txt");
        std::fs::write(&transcript, "x").unwrap();
        let err = run_cli_once(&settings_for(&cli), &transcript, "t", false, std::future::ready(Default::default())).await.unwrap_err();
        assert_ne!(err, AUTH_ERROR);
        assert!(err.contains("529"), "причина потерялась: {}", err);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn login_status_is_read_from_cli() {
        let dir = temp_dir("status");
        let yes = fake_cli(&dir, r#"[ "$1 $2 $3" = "auth status --json" ] && echo '{"loggedIn": true, "authMethod": "claude.ai"}'"#);
        assert_eq!(claude_logged_in(&yes).await, Some(true));
        let no = fake_cli(&dir, r#"echo '{"loggedIn": false, "authMethod": "none"}'"#);
        assert_eq!(claude_logged_in(&no).await, Some(false));
        let junk = fake_cli(&dir, r#"echo 'command not found'"#);
        assert_eq!(claude_logged_in(&junk).await, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Зависший CLI снимается вместе с брошенным ожиданием (так работает 12-минутный предел).
    #[tokio::test]
    async fn abandoned_wait_kills_process() {
        let child = tokio::process::Command::new("sleep")
            .arg("30")
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let pid = child.id().unwrap();
        let r = tokio::time::timeout(std::time::Duration::from_millis(300), child.wait_with_output()).await;
        assert!(r.is_err());
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let alive = std::process::Command::new("kill").args(["-0", &pid.to_string()]).status().unwrap().success();
        assert!(!alive, "процесс {} остался жить после таймаута", pid);
    }

    /// Настоящий Claude на этом компьютере (запуск вручную: --ignored).
    #[tokio::test]
    #[ignore]
    async fn real_claude_status_on_this_mac() {
        let cli = resolve_cli("claude").expect("claude не найден");
        println!("claude: {:?}, вход: {:?}", cli, claude_logged_in(&cli).await);
    }
}
