//! Проверка вычитки и резюме на КОПИИ базы приложения (19.11.2026) - тем же порядком, что фоновое задание после
//! встречи: словарь встречи, затем вычитка и резюме параллельно (резюме читает текст до вычитки), резюме - в копию.
//! На сервер ничего не уходит: копию готовит отдельный скрипт-стенд с выключенной отправкой; программа проверяет это
//! сама и без выключенной отправки не работает.
//!
//! Запуск: quality_try <копия базы> <id встречи> [--fresh]
//!   --fresh - сначала стереть вычитку встречи в копии (как у только что записанной встречи)
//!        quality_try <копия базы> <id встречи> --fix <как записано> <как правильно>
//!   --fix - «Исправить везде» тем же кодом, что кнопка в приложении (без отправки на сервер)
use app_lib::database::repositories::meeting::MeetingsRepository;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (db, meeting) = (a[1].clone(), a[2].clone());
    let fresh = a.iter().any(|x| x == "--fresh");
    // Журнал приложения (отклонённые правки, добор, словарь) - в вывод: RUST_LOG=info.
    let _ = env_logger::builder().format_timestamp(None).try_init();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let pool = sqlx::SqlitePool::connect(&format!("sqlite:{}", db)).await.expect("база");
        sqlx::migrate!("./migrations").run(&pool).await.expect("миграции");
        let server = app_lib::insapp_server::load_settings(&pool).await;
        let local_only = MeetingsRepository::get_cloud_opt_out(&pool, &meeting).await.unwrap_or(false);
        if server.auto_upload || !local_only || !server.server_url.starts_with("http://127.0.0.1") {
            println!("СТОП: в копии не выключена отправка на сервер - подготовь копию стендом");
            return;
        }
        if fresh {
            sqlx::query("UPDATE transcripts SET polished = NULL WHERE meeting_id = ?").bind(&meeting).execute(&pool).await.unwrap();
            sqlx::query("UPDATE meetings SET polished_at = NULL WHERE id = ?").bind(&meeting).execute(&pool).await.unwrap();
        }
        if let Some(i) = a.iter().position(|x| x == "--fix") {
            let (wrong, right) = (a[i + 1].clone(), a[i + 2].clone());
            let t = std::time::Instant::now();
            match app_lib::meeting_glossary::fix_term(&pool, &meeting, &wrong, &right).await {
                Ok(r) => println!(
                    "ИСПРАВИТЬ ВЕЗДЕ «{}» -> «{}» за {:.0} с: найдено {}, исправлено {}, резюме {}",
                    wrong, right, t.elapsed().as_secs_f64(), r.found, r.fixed, r.summary_fixed
                ),
                Err(e) => println!("ИСПРАВИТЬ ВЕЗДЕ: ошибка {}", e),
            }
            return;
        }
        let settings = app_lib::pty_terminal_commands::load_ai_settings(&pool).await;
        println!("модель {}, вычитка {}", settings.model, settings.polish);
        // Как фоновое задание: словарь собирается сразу и параллельно, вычитка его ждёт, резюме берёт на сверке.
        use futures_util::FutureExt;
        let t0 = std::time::Instant::now();
        let glossary = {
            let (pool, m, st) = (pool.clone(), meeting.clone(), settings.clone());
            async move {
                let g = app_lib::meeting_glossary::prepare(&pool, &m, &st).await;
                println!("СЛОВАРЬ за {:.0} с: названий {}", t0.elapsed().as_secs_f64(), g.terms.len());
                for t in &g.terms {
                    println!("  {} <- {}", t.right, t.wrong.join(" | "));
                }
                g
            }
            .boxed()
            .shared()
        };
        tokio::spawn(glossary.clone());
        let polish = {
            let (pool, m, st, g) = (pool.clone(), meeting.clone(), settings.clone(), glossary.clone());
            tokio::spawn(async move {
                let g = g.await;
                app_lib::transcript_polish::polish_meeting(&pool, &m, &st, &g).await
            })
        };
        match app_lib::pty_terminal_commands::summary_markdown_headless(&pool, &meeting, glossary.clone()).await {
            Ok(md) => {
                println!("РЕЗЮМЕ за {:.0} с, {} знаков", t0.elapsed().as_secs_f64(), md.chars().count());
                app_lib::pty_terminal_commands::store_summary_markdown(&pool, &meeting, &md).await.expect("резюме в копию");
            }
            Err(e) => println!("РЕЗЮМЕ не получилось: {}", e),
        }
        match polish.await.unwrap() {
            Ok(st) => println!(
                "ВЫЧИТКА: реплик {}, исправлено {}, убрано {}, отклонено {}, добор {} (всего {:.0} с)",
                st.lines, st.changed, st.removed, st.rejected, st.rechecked, t0.elapsed().as_secs_f64()
            ),
            Err(e) => println!("ВЫЧИТКА не получилась: {}", e),
        }
    });
}
