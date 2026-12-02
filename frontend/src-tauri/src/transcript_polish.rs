//! Вычитка расшифровки после встречи.
//!
//! Geo 14.10.2026: «после каждой встречи генерится резюме, но расшифровку никто не корректирует... пусть Claude
//! по моему словарику и памяти поправит - "опишка" через «о» станет API, названия компаний, имена, фамилии,
//! паразиты, кривые и полупустые реплики, артефакты» (пример: «ф ф ф ф ф ф ф ф ф функциональности своей страны»).
//!
//! Делает тот же Claude (или Codex), что пишет резюме, с памятью пользователя - в том же фоновом задании, параллельно
//! с резюме (резюме не ждёт: часовая встреча вычитывается 5-10 минут). Исходный текст распознавания не трогаем:
//! вычитанный лежит рядом (transcripts.polished), экран встречи умеет показать «как распознано». После вычитки
//! расшифровка заново уходит на сервер - ссылка «Поделиться» показывает чистый текст.
//!
//! Модели отдаём реплики с номерами кусками по LINES_PER_CALL, назад просим только изменённые строки в JSON.
//! Каждую правку проверяем: модель не должна дописывать от себя, выбрасывать смысл или менять числа (`accept`).
//!
//! С 19.11.2026 каждый кусок получает словарь всей встречи (meeting_glossary: как пишутся имена и названия, которые
//! распознавание исказило), а после кусков идёт добор: реплики, где искажение из словаря осталось, вычитываются ещё раз
//! отдельным запросом - только имена (случай 19.11: одно имя - семь написаний, четыре реплики с ним вычитка
//! не тронула, а одно число заменила другим).

use crate::meeting_glossary::MeetingGlossary;
use crate::pty_terminal_commands::{run_cli_attempt, summary_attempts, AiSummarySettings, CliAttempt, AUTH_ERROR};
use sqlx::SqlitePool;
use std::collections::HashMap;
use tauri::Emitter;

/// Сколько реплик отдаём модели за один запрос: ответ должен уместиться в одно сообщение модели (на пробе 14.10
/// 250 реплик с обычным усилием дали обрезанный ответ - дошли последние 7 правок). Часовая встреча (~500 реплик) -
/// четыре запроса, идут по три одновременно, каждый ~1 минута с низким усилием.
const LINES_PER_CALL: usize = 150;
/// Встреча короче - вычитывать нечего (проверка звука, случайный старт).
pub const MIN_LINES: usize = 8;
/// Добор по словарю: реплик за один запрос (в ответе - только исправленные).
const RECHECK_PER_CALL: usize = 100;

const PROMPT: &str = "Ниже кусок расшифровки встречи «{title}». Расшифровку делало распознавание речи на слух, \
поэтому в ней ошибки. Каждая строка: [номер] время Имя: текст. Участники встречи: {people}.

РЕЖИМ: работа делается в фоне, собеседника нет - не задавай вопросов и не пиши ничего, кроме ответа в формате ниже.

Сделай вычитку - исправь расшифровку так, как её записал бы внимательный человек, который слышал разговор:
1. Имена, фамилии, названия компаний, партнёров, продуктов и термины пиши так, как они записаны в словаре этой \
встречи (он ниже, если есть) и у тебя в памяти и инструкциях (CLAUDE.md, AGENTS.md, память проекта, списки \
правильного написания). Если там их нет - как они пишутся на самом деле: «апишка», «опишка», «апи» - это API (три \
латинские буквы: «дадите API», «по API»); так же NDA, CPA, MCC, SDK и т.п. Одно и то же имя пиши везде одинаково и \
склоняй по-русски («с Сергеем», «к Сергею»).
2. Слова, которые распознались неправильно, восстанавливай по смыслу этой и соседних реплик, но только на слово, \
которое ЗВУЧИТ похоже на распознанное («функциональности своей страны» -> «функциональности со своей стороны», \
«на смесь назад» -> «месяц назад», но не «неделю назад»). Даты, суммы, сроки и числа не угадывай: цифры оставь ровно \
как распознаны, даже если они выглядят странно («5-5 тысяч» так и оставь). Цифрами можно записать только число, \
сказанное словами («двадцать третьего» -> 23).
3. Убери мусор распознавания: повторы одного звука или слова подряд («ф ф ф ф», «в в в в»), бессмысленные обрывки, \
случайные английские слова посреди русской речи.
4. Убери слова-паразиты (ну, вот, как бы, типа, короче, это самое, э-э), если без них смысл не меняется; \
повтор слова при запинке оставь один раз («я я думаю» -> «я думаю»).
5. Расставь знаки препинания и заглавные буквы.
6. Ничего не добавляй от себя, не пересказывай, не сокращай мысль и не меняй смысл. Короткие ответы («да», «угу», \
«понял») оставляй. Если не уверен, что было сказано на самом деле, - оставь как есть.
7. Строку удаляй целиком, только если в ней нет ни одного осмысленного слова. Если после мусора есть осмысленные \
слова («ф ф ф ф функциональности своей страны»), оставь их и исправь. Слова между строками не переноси, строки \
не объединяй.

Правила из памяти о формате ответов в чате здесь не действуют: формат задаёт этот запрос.
Ответ: только изменённые строки, по одной на строку, в виде JSON {\"n\": номер, \"text\": \"исправленный текст\"}. \
Строку, которую надо удалить, - {\"n\": номер, \"text\": \"\"}. Строки без изменений не выводи; имя и время не пиши, \
только текст реплики. Весь ответ - между строками <<<ВЫЧИТКА и ВЫЧИТКА>>>, без пояснений.

";

/// «Апишка», «опишку», «опихи», «апи» - это API: модель на пробе 14.10 оставляла «опишку» даже с правилом в промпте,
/// поэтому заменяем сами, после модели и во всех репликах (Geo 14.10: «о пишка через о - заменить на API, три буквы»).
static API_SLANG: once_cell::sync::Lazy<regex::Regex> = once_cell::sync::Lazy::new(|| {
    regex::Regex::new(r"(?i)\b(?:[ао]пи(?:шк|х)[а-яё]*|апи)\b").expect("regex")
});

/// Слова-термины, которые вычитка исправляет сама, без модели.
pub fn fix_terms(text: &str) -> String {
    API_SLANG.replace_all(text, "API").into_owned()
}

/// Реплика, как её видит модель.
#[derive(Debug, Clone)]
pub struct Line {
    pub n: usize,
    pub id: String,
    pub time: String,
    pub who: Option<String>,
    pub text: String,
}

/// Итог вычитки одной встречи.
#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct PolishStats {
    pub lines: usize,
    pub changed: usize,
    pub removed: usize,
    /// Правки, которые модель предложила, а проверка отклонила (дописала от себя / выбросила смысл / сменила число).
    pub rejected: usize,
    /// Реплик ушло в добор по словарю встречи (после вычитки в них осталось искажение имени или названия).
    pub rechecked: usize,
}

/// Добор по словарю встречи: реплики, где после вычитки осталось искажение имени или названия.
const RECHECK_PROMPT: &str = "Ниже реплики из расшифровки встречи «{title}». Расшифровку делало распознавание речи \
на слух, и в репликах с номерами оно исказило имена или названия из словаря встречи.

РЕЖИМ: работа делается в фоне, собеседника нет - не задавай вопросов и не пиши ничего, кроме ответа в формате ниже.

Словарь встречи (правильное написание ← как исказило распознавание):
{glossary}

Исправь в каждой реплике с номером только эти искажения: напиши имя или название правильно и в нужном падеже \
(«с Сергеем», «к Сергею», «Сергей сказал»). Если искажение сломало фразу - часть имени распозналась отдельным словом \
(«Серге и не сказал» вместо «Сергей сказал»), - восстанови её по звучанию и по соседним репликам: они даны для \
понимания и начинаются со знака «~», их не правь. У реплики, которую уже исправляли, в скобках - как она \
распознана на слух: если имя в ней уже написано правильно, проверь, не осталось ли от искажения лишних слов. \
Правь текст до скобок; слова из скобок обратно не возвращай. Если в реплике это слово значит другое, а не имя или название \
из словаря, - не меняй её. Больше ничего не меняй: ни других слов, ни чисел, ни порядка слов.

Правила из памяти о формате ответов в чате здесь не действуют: формат задаёт этот запрос.
Ответ: только изменённые реплики, по одной на строку, в виде JSON {\"n\": номер, \"text\": \"исправленный текст\"}. \
Весь ответ - между строками <<<ВЫЧИТКА и ВЫЧИТКА>>>, без пояснений.

";

pub fn build_prompt(title: &str, people: &str, glossary: &str, chunk: &[Line]) -> String {
    let mut s = PROMPT.replace("{title}", title).replace("{people}", people);
    if !glossary.trim().is_empty() {
        s.push_str(
            "Словарь этой встречи - имена и названия, которые распознавание исказило (правильно ← как распознано). \
             Пиши их только так, в том числе там, где искажение записано иначе:\n",
        );
        s.push_str(glossary.trim());
        s.push_str("\n\n");
    }
    for l in chunk {
        match &l.who {
            Some(who) => s.push_str(&format!("[{}] {} {}: {}\n", l.n, l.time, who, l.text)),
            None => s.push_str(&format!("[{}] {} {}\n", l.n, l.time, l.text)),
        }
    }
    s
}

/// Правки из ответа модели: номер строки -> новый текст (пустой - убрать строку).
/// Берём только строки-JSON между метками; без меток - пусто (ответ не в формате - ничего не меняем).
pub fn parse_answer(answer: &str) -> Vec<(usize, String)> {
    let open = answer.find("<<<ВЫЧИТКА").map(|i| i + "<<<ВЫЧИТКА".len());
    let close = answer.rfind("ВЫЧИТКА>>>");
    // Ответ без начальной метки (длинный ответ доходит обрезанным сверху) - берём то, что дошло до конечной.
    let (start, end) = match (open, close) {
        (Some(o), Some(c)) if c >= o => (o, c),
        (Some(o), _) => (o, answer.len()),
        (None, Some(c)) => (0, c),
        (None, None) => return Vec::new(),
    };
    answer[start..end]
        .lines()
        .filter_map(|raw| {
            let raw = raw.trim().trim_end_matches(',');
            if !raw.starts_with('{') {
                return None;
            }
            let v: serde_json::Value = serde_json::from_str(raw).ok()?;
            let n = v.get("n")?.as_u64()? as usize;
            let text = v.get("text")?.as_str()?.trim().to_string();
            Some((n, text))
        })
        .collect()
}

/// Слова реплики без мусора: однобуквенные обрывки выкинуты, повторы подряд схлопнуты («ф ф ф ф функциональности»
/// -> «функциональности»). По ним меряем, сколько смысла было в исходной реплике.
fn meaningful_words(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in text.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() >= 2) {
        // «идет» и «идёт» - одно слово (проба 19.11: правка «идет» -> «идёт» считалась потерей смысла).
        let w = w.to_lowercase().replace('ё', "е");
        if out.last() != Some(&w) {
            out.push(w);
        }
    }
    out
}

/// Слова-паразиты и служебные слова: их вычитка вправе убирать, в проверке «смысл сохранён» они не считаются.
const LIGHT_WORDS: &[&str] = &[
    "ну", "вот", "как", "бы", "типа", "короче", "значит", "это", "самое", "так", "сказать", "вообще", "просто",
    "собственно", "там", "тут", "такой", "такая", "такие", "такое", "как-бы", "блин", "окей", "ладно", "давай",
    "смотри", "слушай", "понимаешь", "знаешь", "скажем", "условно", "грубо", "говоря", "общем", "кстати", "да",
    // «то есть» - самый частый паразит.
    "есть",
];

/// Содержательные слова реплики: от 4 букв, не паразиты, повторы подряд схлопнуты.
fn content_words(text: &str) -> Vec<String> {
    meaningful_words(text)
        .into_iter()
        .filter(|w| w.chars().count() >= 4 && !LIGHT_WORDS.contains(&w.as_str()))
        .collect()
}

/// Есть ли слово в новом тексте с точностью до окончания (первые 5 букв; «вендорам» = «вендоров»).
fn kept(word: &str, new_words: &[String]) -> bool {
    let stem: String = word.chars().take(5).collect();
    new_words.iter().any(|w| w.starts_with(&stem) || stem.starts_with(w.as_str()))
}

/// Число словами («двадцать», «третьего», «пятьсот») - вычитка вправе записать его цифрами.
fn is_number_word(word: &str) -> bool {
    const STEMS: &[&str] = &[
        "один", "одно", "два", "двух", "две", "три", "трёх", "трех", "четыр", "пят", "шест", "сем", "восем", "девят",
        "десят", "одиннадц", "двенадц", "тринадц", "четырнадц", "пятнадц", "шестнадц", "семнадц", "восемнадц",
        "девятнадц", "двадцат", "тридцат", "сорок", "пятьдес", "шестьдес", "семьдес", "восемьдес", "девяност",
        "сто", "двест", "трист", "четырест", "пятьсот", "шестьсот", "семьсот", "восемьсот", "девятьсот", "тысяч",
        "миллион", "миллиард", "перв", "втор", "трет", "четвёрт", "четверт", "полтор",
    ];
    STEMS.iter().any(|s| word.starts_with(s))
}

/// Числа цифрами: «3-3» -> [3, 3], «1,5» -> [1.5], «3 000 000» -> [3000000]. Цифры, прилипшие к буквам (B2B, 1С, 4G), -
/// часть названия, не число.
fn digit_numbers(text: &str) -> Vec<String> {
    digit_runs(text, false)
}

/// Все числа цифрами, включая прилипшие к буквам (`glued = true`): «Теле2» -> [2].
fn digit_runs(text: &str, glued_too: bool) -> Vec<String> {
    let c: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < c.len() {
        if !c[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        let mut s = String::new();
        while i < c.len() && c[i].is_ascii_digit() {
            s.push(c[i]);
            i += 1;
        }
        // Группы разрядов через пробел: «3 000 000».
        while i + 4 <= c.len()
            && matches!(c[i], ' ' | '\u{a0}' | '\u{202f}' | '\u{2009}')
            && c[i + 1..i + 4].iter().all(|d| d.is_ascii_digit())
            && c.get(i + 4).map_or(true, |d| !d.is_ascii_digit())
        {
            s.extend(&c[i + 1..i + 4]);
            i += 4;
        }
        // Дробная часть: «1,5», «2.75».
        if i + 1 < c.len() && (c[i] == ',' || c[i] == '.') && c[i + 1].is_ascii_digit() {
            s.push('.');
            i += 1;
            while i < c.len() && c[i].is_ascii_digit() {
                s.push(c[i]);
                i += 1;
            }
        }
        let glued = (start > 0 && c[start - 1].is_alphabetic()) || c.get(i).map_or(false, |d| d.is_alphabetic());
        if !glued || glued_too {
            out.push(normalize_number(&s));
        }
    }
    out
}

/// «05» -> «5», «2.50» -> «2.5»: одно число - одна запись.
fn normalize_number(s: &str) -> String {
    let (int, frac) = s.split_once('.').unwrap_or((s, ""));
    let int = int.trim_start_matches('0');
    let int = if int.is_empty() { "0" } else { int };
    let frac = frac.trim_end_matches('0');
    if frac.is_empty() { int.to_string() } else { format!("{}.{}", int, frac) }
}

/// Число словами: значение и «множитель ли это» (тысяча, миллион, «лям»).
static NUMBER_WORDS: once_cell::sync::Lazy<Vec<(regex::Regex, f64, bool)>> = once_cell::sync::Lazy::new(|| {
    let table: &[(&str, f64, bool)] = &[
        (r"^(нол|нул)(ь|я|ю|ём|ем|е)$|^нулев\w*$", 0.0, false),
        (r"^(один|одна|одно|одного|одной|одному|одним|одну|одном)$|^перв\w*$", 1.0, false),
        (r"^(два|две|двух|двум|двумя)$|^втор(ой|ого|ому|ым|ом|ая|ую|ое|ые|ых|ыми)$", 2.0, false),
        (r"^(три|тр[её]х|тр[её]м|тремя)$|^трет(ий|ьего|ьему|ьим|ьем|ья|ьей|ью|ье|ьи|ьих)$", 3.0, false),
        (r"^четыр(е|[её]х|[её]м|ьмя)$|^четв[её]рт\w*$", 4.0, false),
        (r"^пят(ь|и|ью|ый|ого|ому|ым|ом|ая|ой|ую|ое|ые|ых)$", 5.0, false),
        (r"^шест(ь|и|ью|ой|ого|ому|ым|ом|ая|ую|ое|ые|ых)$", 6.0, false),
        (r"^сем(ь|и|ью)$|^седьм\w*$", 7.0, false),
        (r"^вос(емь|ьми|емью|ьмой|ьмого|ьмому|ьмым|ьмом|ьмая|ьмую|ьмое|ьмые|ьмых)$", 8.0, false),
        (r"^девят(ь|и|ью|ый|ого|ому|ым|ом|ая|ой|ую|ое|ые|ых)$", 9.0, false),
        (r"^десят(ь|и|ью|ый|ого|ому|ым|ом|ая|ой|ую|ое|ые|ых|ок|ка|ки|ков)$", 10.0, false),
        (r"^одиннадцат\w*$", 11.0, false),
        (r"^двенадцат\w*$", 12.0, false),
        (r"^тринадцат\w*$", 13.0, false),
        (r"^четырнадцат\w*$", 14.0, false),
        (r"^пятнадцат\w*$", 15.0, false),
        (r"^шестнадцат\w*$", 16.0, false),
        (r"^семнадцат\w*$", 17.0, false),
        (r"^восемнадцат\w*$", 18.0, false),
        (r"^девятнадцат\w*$", 19.0, false),
        (r"^двадцат\w*$", 20.0, false),
        (r"^тридцат\w*$", 30.0, false),
        (r"^сорок(а|ов\w*)?$", 40.0, false),
        (r"^пятьдесят$|^пятидесят\w*$", 50.0, false),
        (r"^шестьдесят$|^шестидесят\w*$", 60.0, false),
        (r"^семьдесят$|^семидесят\w*$", 70.0, false),
        (r"^восемьдесят$|^восьмидесят\w*$", 80.0, false),
        (r"^девяност\w*$", 90.0, false),
        (r"^(сто|ста|сотый|сотого|сотом|сотая|сотню|сотни|сотня|сотен)$", 100.0, false),
        (r"^двест[иа]$|^двухсот\w*$", 200.0, false),
        (r"^трист[аи]$|^тр[её]хсот\w*$", 300.0, false),
        (r"^четырест[аи]$|^четыр[её]хсот\w*$", 400.0, false),
        (r"^пятьсот$|^пятисот\w*$", 500.0, false),
        (r"^шестьсот$|^шестисот\w*$", 600.0, false),
        (r"^семьсот$|^семисот\w*$", 700.0, false),
        (r"^восемьсот$|^восьмисот\w*$", 800.0, false),
        (r"^девятьсот$|^девятисот\w*$", 900.0, false),
        (r"^полтор(а|ы|ух|ам)$", 1.5, false),
        (r"^(тысяч\w*|тыщ\w*|тыс)$", 1_000.0, true),
        (r"^(миллион\w*|млн|лям\w*|лимон\w*)$", 1_000_000.0, true),
        (r"^(миллиард\w*|млрд|ярд\w*)$", 1_000_000_000.0, true),
    ];
    table.iter().map(|(p, v, m)| (regex::Regex::new(p).expect("regex"), *v, *m)).collect()
});

fn format_value(v: f64) -> String {
    if v.fract() == 0.0 { format!("{}", v as u64) } else { normalize_number(&format!("{}", v)) }
}

/// Числа, сказанные словами, со всеми промежуточными суммами: «двадцать третьего» -> 20, 3, 23;
/// «две тысячи двадцать шестого» -> ..., 2000, 2026; «три миллиона» -> 3, 3000000.
fn word_numbers(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let (mut total, mut group, mut in_run) = (0f64, 0f64, false);
    for w in text.split(|c: char| !c.is_alphabetic()).filter(|w| !w.is_empty()) {
        let lw = w.to_lowercase();
        match NUMBER_WORDS.iter().find(|(re, _, _)| re.is_match(&lw)) {
            Some((_, v, mult)) => {
                if !in_run {
                    total = 0.0;
                    group = 0.0;
                    in_run = true;
                }
                out.push(format_value(*v));
                if *mult {
                    total += if group == 0.0 { 1.0 } else { group } * v;
                    group = 0.0;
                    out.push(format_value(total));
                } else {
                    group += v;
                    out.push(format_value(group));
                    out.push(format_value(total + group));
                }
            }
            None => in_run = false,
        }
    }
    out
}

/// Числа не меняются: каждое число цифрами в новом тексте было в реплике (цифрами или словами), и ни одно число
/// реплики не пропало. Проба 19.11: вычитка заменила распознанное число другим.
pub fn numbers_ok(old: &str, new: &str) -> bool {
    let old_digits = digit_numbers(old);
    let new_digits = digit_numbers(new);
    let mut allowed: std::collections::HashSet<String> = old_digits.iter().cloned().collect();
    allowed.extend(word_numbers(old));
    if new_digits.iter().any(|n| !allowed.contains(n)) {
        return false;
    }
    let mut kept: std::collections::HashSet<String> = digit_runs(new, true).into_iter().collect();
    kept.extend(word_numbers(new));
    old_digits.iter().all(|n| kept.contains(n))
}

/// Местоимения 1-го и 2-го лица парами: замена одного на другое меняет, кто что делает.
const PRONOUN_PAIRS: &[(&[&str], &[&str])] = &[
    (&["мы", "нас", "нам", "нами"], &["вы", "вас", "вам", "вами"]),
    (
        &["наш", "наша", "наше", "нашу", "нашего", "нашей", "нашему", "нашим", "наших", "нашими", "нашем", "наши"],
        &["ваш", "ваша", "ваше", "вашу", "вашего", "вашей", "вашему", "вашим", "ваших", "вашими", "вашем", "ваши"],
    ),
    (&["я", "меня", "мне", "мной"], &["ты", "тебя", "тебе", "тобой"]),
];

/// Местоимения не поменялись местами: «повторить нашу схему, как у нас» -> «вашу ... у вас» (проба 19.11,
/// встреча с партнёром) - смысл другой, а слова короткие, и проверка содержательных слов этого не видит.
pub fn pronouns_kept(old: &str, new: &str) -> bool {
    let count = |text: &str, group: &[&str]| -> usize {
        text.split(|c: char| !c.is_alphabetic()).filter(|w| group.contains(&w.to_lowercase().as_str())).count()
    };
    PRONOUN_PAIRS.iter().all(|(a, b)| {
        let (a0, a1, b0, b1) = (count(old, a), count(new, a), count(old, b), count(new, b));
        !((a1 > a0 && b1 < b0) || (b1 > b0 && a1 < a0))
    })
}

/// Можно ли принять правку. Модель просили ничего не дописывать и не выбрасывать смысл; проверяем:
/// - удалить строку можно, только если в ней было мало смысла (до 6 осмысленных слов);
/// - новый текст не длиннее исходного в 1,5 раза (+30 знаков на пунктуацию и замены вроде «апишка» -> API);
/// - из содержательных слов исходной реплики пропасть могут только распознанные с ошибкой: не больше
///   двух и не больше трети (Haiku на пробе 14.10 урезал длинную реплику до первой фразы - такие правки
///   отбрасываем);
/// - числа те же (`numbers_ok`), «мы/вы», «наш/ваш», «я/ты» не поменялись местами (`pronouns_kept`).
pub fn accept(old: &str, new: &str) -> bool {
    accept_in(old, new, true)
}

/// То же с учётом языка встречи: в русской встрече реплику латиницей без кириллицы («If I might.», «Even that uh»)
/// можно убрать как мусор распознавания.
pub fn accept_in(old: &str, new: &str, russian_meeting: bool) -> bool {
    if new.trim().is_empty() {
        // Убрать можно только реплику без смысла: не больше одного содержательного слова («Ииии, ну то есть»).
        // Проба 14.10: «ф ф ф ф функциональности своей страны» модель убрала целиком - так нельзя.
        let latin_junk = russian_meeting
            && !old.chars().any(|c| ('а'..='я').contains(&c.to_lowercase().next().unwrap_or(c)) || c == 'ё' || c == 'Ё')
            && meaningful_words(old).len() <= 4;
        return content_words(old).len() <= 1 || latin_junk;
    }
    let (old_len, new_len) = (old.chars().count(), new.chars().count());
    if new_len as f64 > old_len as f64 * 1.5 + 30.0 {
        return false;
    }
    let was = content_words(old);
    let now = meaningful_words(new);
    let has_digits = new.chars().any(|c| c.is_ascii_digit());
    // Новые слова латиницей - термины, записанные как пишутся («Фрэндс энд Фэмили» -> Friends and Family): столько же
    // пропавших русских слов не считаем потерей.
    let mut latin_new = now
        .iter()
        .filter(|w| w.chars().all(|c| c.is_ascii_alphanumeric()) && w.chars().any(|c| c.is_ascii_alphabetic()))
        .filter(|w| !meaningful_words(old).contains(w))
        .count();
    let mut lost = 0usize;
    for w in was.iter().filter(|w| !kept(w, &now)) {
        if has_digits && is_number_word(w) {
            continue;
        }
        if latin_new > 0 && w.chars().any(|c| ('а'..='я').contains(&c) || c == 'ё') {
            latin_new -= 1;
            continue;
        }
        lost += 1;
    }
    lost <= 2.max(was.len() / 3) && numbers_ok(old, new) && pronouns_kept(old, new)
}

/// Имя участника для модели: заданное пользователем, иначе «Вы» / «Собеседник N».
fn who(speaker: Option<&str>, names: &HashMap<String, String>) -> Option<String> {
    speaker.and_then(|k| crate::insapp_server::speaker_display_name(k, names))
}

/// Реплики встречи по порядку - для вычитки, словаря и правки имён.
pub struct MeetingLines {
    pub title: String,
    pub lines: Vec<Line>,
    /// Участники для промпта: «Вы (Имя Фамилия), Иван, Собеседник 1».
    pub people: String,
    /// Встреча на русском (тогда реплику латиницей без кириллицы можно убрать как мусор).
    pub russian: bool,
}

/// Прочитать реплики встречи. `shown` - показываемый текст (вычитанный, если вычитка была), иначе - как распознано.
pub async fn load_lines(pool: &SqlitePool, meeting_id: &str, shown: bool) -> Result<MeetingLines, String> {
    let title: String = sqlx::query_as::<_, (String,)>("SELECT title FROM meetings WHERE id = ?")
        .bind(meeting_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| e.to_string())?
        .map(|(t,)| t)
        .unwrap_or_else(|| "Встреча".to_string());
    let sql = if shown {
        "SELECT id, COALESCE(polished, transcript), audio_start_time, speaker FROM transcripts WHERE meeting_id = ?
         ORDER BY audio_start_time ASC NULLS LAST, timestamp ASC"
    } else {
        "SELECT id, transcript, audio_start_time, speaker FROM transcripts WHERE meeting_id = ?
         ORDER BY audio_start_time ASC NULLS LAST, timestamp ASC"
    };
    let rows: Vec<(String, String, Option<f64>, Option<String>)> = sqlx::query_as(sql)
        .bind(meeting_id)
        .fetch_all(pool)
        .await
        .map_err(|e| format!("не прочитать расшифровку: {}", e))?;
    let names: HashMap<String, String> =
        crate::database::repositories::transcript::TranscriptsRepository::get_speaker_names(pool, meeting_id)
            .await
            .unwrap_or_default()
            .into_iter()
            .collect();
    let lines: Vec<Line> = rows
        .iter()
        .enumerate()
        .map(|(i, (id, text, start, speaker))| {
            let t = start.unwrap_or(0.0).max(0.0) as u64;
            Line {
                n: i + 1,
                id: id.clone(),
                time: format!("{:02}:{:02}", t / 60, t % 60),
                who: who(speaker.as_deref(), &names),
                text: text.trim().to_string(),
            }
        })
        .collect();
    let nonempty: Vec<&Line> = lines.iter().filter(|l| !l.text.is_empty()).collect();
    let russian = crate::audio::fillers::is_russian_context(
        nonempty.iter().filter(|l| crate::audio::fillers::has_cyrillic(&l.text)).count() as u64,
        nonempty.len() as u64,
    );
    let mut people: Vec<String> = lines.iter().filter_map(|l| l.who.clone()).collect();
    people.sort();
    people.dedup();
    let me = crate::insapp_server::get_full_name();
    let people = people
        .into_iter()
        .map(|p| if p == "Вы" && !me.trim().is_empty() { format!("Вы ({})", me.trim()) } else { p })
        .collect::<Vec<_>>()
        .join(", ");
    Ok(MeetingLines { title, lines, people, russian })
}

/// Попытки запуска для вычитки и словаря: как у резюме - сначала с памятью пользователя, при быстром отказе - без неё;
/// у Claude - с указанным усилием (старый CLI без --effort откажет сразу - тогда тот же запуск без него).
pub(crate) fn attempts_with_effort(settings: &AiSummarySettings, effort: &str) -> Vec<CliAttempt> {
    let workdir = std::env::temp_dir();
    let base = summary_attempts(
        settings,
        &workdir.to_string_lossy(),
        crate::pty_terminal_commands::summary_memory_workdir(),
    );
    let mut attempts = Vec::new();
    for a in base {
        if settings.provider == "claude" && effort != "default" && !effort.is_empty() {
            let mut with_effort = a.clone();
            with_effort.args.push("--effort".to_string());
            with_effort.args.push(effort.to_string());
            attempts.push(with_effort);
        }
        attempts.push(a);
    }
    attempts
}

/// Первый удачный запуск: при быстром отказе (до 90 с, не «Claude не авторизован») - следующая попытка.
/// Возвращает номер сработавшей попытки (остальные запросы идут ею же) и ответ.
pub(crate) async fn run_first_ok(attempts: &[CliAttempt], prompt: &str) -> Result<(usize, String), String> {
    let mut i = 0usize;
    loop {
        let started = std::time::Instant::now();
        match run_cli_attempt(&attempts[i], prompt, false).await {
            Ok(text) => return Ok((i, text)),
            Err(e) => {
                let quick = started.elapsed() < std::time::Duration::from_secs(90);
                if !quick || e == AUTH_ERROR || i + 1 >= attempts.len() {
                    return Err(e);
                }
                log::warn!("[polish] запуск «{}» не удался ({}) - пробую следующий", attempts[i].label, e);
                i += 1;
            }
        }
    }
}

/// Пользователь сам сказал, как пишется («Исправить везде»): исправлять во всех указанных репликах, без оговорки
/// «если слово значит другое».
const USER_SAID: &str = "Пользователь сам указал, что в этой встрече эти слова - искажения имени или названия из \
словаря: исправь их во всех репликах с номерами.";

/// Запрос добора: словарь встречи; если пользователь сам сказал, как пишется, - без оговорки «слово значит другое».
fn recheck_prompt(title: &str, glossary: &str, user_said: bool) -> String {
    let mut prompt = RECHECK_PROMPT.replace("{title}", title).replace("{glossary}", glossary.trim());
    if user_said {
        prompt = prompt.replace(
            "Если в реплике это слово значит другое, а не имя или название из словаря, - не меняй её. ",
            "",
        );
        prompt.push_str(USER_SAID);
        prompt.push_str("\n\n");
    }
    prompt
}

/// Исправить имена и названия из словаря в указанных репликах (добор после вычитки и «Исправить везде»).
/// `current` - текущий текст всех реплик (индекс = номер - 1); `attempts` - способы запуска по порядку (быстрый отказ
/// первого - следующий). Возвращает принятые правки, число отклонённых и удалось ли достучаться до модели.
/// Короткие служебные слова, которые правка имени может добавить («сана толем» -> «с Анатолием»).
const PREPOSITIONS: &[&str] = &[
    "с", "к", "в", "у", "о", "на", "по", "от", "до", "за", "из", "со", "ко", "во", "об", "обо", "при", "про", "для",
    "без", "над", "под", "и",
];

fn plain_words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase().replace('ё', "е"))
        .collect()
}

/// Правка имени не приносит новых слов, кроме самого имени (в любом падеже) и предлогов. Проба 19.11: модель, видя
/// рядом распознанный текст, возвращала в вычитанную реплику убранные паразиты («Вот, Иван созвонится...»).
pub fn adds_only_names(old: &str, new: &str, glossary: &MeetingGlossary) -> bool {
    let had: std::collections::HashSet<String> = plain_words(old).into_iter().collect();
    let names: std::collections::HashSet<String> = glossary
        .terms
        .iter()
        .flat_map(|t| plain_words(&t.right))
        .flat_map(|w| crate::meeting_glossary::declensions(&w))
        .map(|w| w.replace('ё', "е"))
        .collect();
    plain_words(new)
        .iter()
        .all(|w| had.contains(w) || names.contains(w) || PREPOSITIONS.contains(&w.as_str()) || w.chars().count() < 2)
}

pub(crate) async fn fix_names_in_lines(
    attempts: &[CliAttempt],
    title: &str,
    glossary: &MeetingGlossary,
    lines: &[Line],
    current: &[String],
    raw: &[String],
    todo: &[usize],
    russian: bool,
    user_said: bool,
) -> (HashMap<usize, String>, usize, bool) {
    let mut fixed: HashMap<usize, String> = HashMap::new();
    let mut rejected = 0usize;
    let mut answered = false;
    let mut from = 0usize;
    if attempts.is_empty() {
        return (fixed, rejected, answered);
    }
    for group in todo.chunks(RECHECK_PER_CALL) {
        let wanted: std::collections::HashSet<usize> = group.iter().copied().collect();
        // Соседние реплики - для понимания (что ответили, что спросили).
        let mut show: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
        for &n in group {
            for k in [n.saturating_sub(1), n, n + 1] {
                if k >= 1 && k <= lines.len() && !current[k - 1].trim().is_empty() {
                    show.insert(k);
                }
            }
        }
        let mut prompt = recheck_prompt(title, &glossary.prompt_lines(), user_said);
        for k in show {
            let l = &lines[k - 1];
            let who = l.who.as_deref().map(|w| format!(" {}:", w)).unwrap_or_default();
            if wanted.contains(&k) {
                // Как распознано - по нему видно, во что имя превратилось на слух («Серге и не» -> «Сергей»).
                let heard = raw.get(k - 1).filter(|r| r.trim() != current[k - 1].trim());
                match heard {
                    Some(r) => prompt.push_str(&format!("[{}] {}{} {} (распознано: «{}»)\n", k, l.time, who, current[k - 1], r)),
                    None => prompt.push_str(&format!("[{}] {}{} {}\n", k, l.time, who, current[k - 1])),
                }
            } else {
                prompt.push_str(&format!("~ {}{} {}\n", l.time, who, current[k - 1]));
            }
        }
        let answer = match run_first_ok(&attempts[from..], &prompt).await {
            Ok((i, a)) => {
                from += i;
                answered = true;
                a
            }
            Err(e) => {
                log::warn!("[polish] правка имён по словарю не удалась: {}", e);
                continue;
            }
        };
        for (n, new) in parse_answer(&answer) {
            if !wanted.contains(&n) {
                continue;
            }
            let old = &current[n - 1];
            if new.is_empty() || new == *old {
                continue;
            }
            if accept_in(old, &new, russian) && adds_only_names(old, &new, glossary) {
                fixed.insert(n, new);
            } else {
                rejected += 1;
                log::info!("[polish] добор: правка строки {} отклонена: «{}» -> «{}»", n, old, new);
            }
        }
    }
    (fixed, rejected, answered)
}

/// Вычитать встречу: правки пишутся в transcripts.polished, отметка - в meetings.polished_at.
/// Ошибка - только если модель не отработала ни одного куска; частичный результат сохраняется.
pub async fn polish_meeting(
    pool: &SqlitePool,
    meeting_id: &str,
    settings: &AiSummarySettings,
    glossary: &MeetingGlossary,
) -> Result<PolishStats, String> {
    if !matches!(settings.provider.as_str(), "claude" | "codex") {
        return Err("вычитка умеет только Claude и Codex".to_string());
    }
    let m = load_lines(pool, meeting_id, false).await?;
    if m.lines.len() < MIN_LINES {
        return Err(format!("встреча слишком короткая ({} реплик)", m.lines.len()));
    }
    let (title, people, lines, russian) = (&m.title, &m.people, &m.lines, m.russian);
    let glossary_lines = glossary.prompt_lines();

    // Claude - с низким усилием: на пробе 14.10 кусок из 200 реплик вычитан за 63 с, с обычным - 11+ минут и обрезанный
    // ответ.
    let effort = std::env::var("INSAPP_POLISH_EFFORT").unwrap_or_else(|_| "low".to_string());
    let attempts = attempts_with_effort(settings, &effort);
    let chunks: Vec<&[Line]> = lines.chunks(LINES_PER_CALL).collect();
    let mut stats = PolishStats { lines: lines.len(), ..Default::default() };

    // Первый кусок - отдельно: по нему выбираем способ запуска.
    let first_prompt = build_prompt(title, people, &glossary_lines, chunks[0]);
    let (use_attempt, first) =
        run_first_ok(&attempts, &first_prompt).await.map_err(|e| format!("вычитка не удалась: {}", e))?;

    // Остальные - по три одновременно: часовая встреча вычитывается за время одного куска, а не трёх.
    // Промпты готовим заранее: в поток уходят только номер куска и строка - без ссылок на куски.
    use futures_util::stream::{self, StreamExt};
    let attempt = &attempts[use_attempt];
    let prompts: Vec<(usize, String)> = chunks
        .iter()
        .enumerate()
        .skip(1)
        .map(|(i, c)| (i, build_prompt(title, people, &glossary_lines, c)))
        .collect();
    let rest: Vec<(usize, Result<String, String>)> = stream::iter(prompts)
        .map(|(i, prompt)| async move { (i, run_cli_attempt(attempt, &prompt, false).await) })
        .buffer_unordered(3)
        .collect()
        .await;

    let mut fixes: HashMap<usize, String> = HashMap::new();
    let mut chunks_ok = 0usize;
    for (i, answer) in std::iter::once((0usize, Ok(first))).chain(rest) {
        let chunk = chunks[i];
        let (lo, hi) = (chunk[0].n, chunk[chunk.len() - 1].n);
        let text = match answer {
            Ok(t) => t,
            Err(e) => {
                log::warn!("[polish] {}: кусок {}-{} не вычитан: {}", meeting_id, lo, hi, e);
                continue;
            }
        };
        chunks_ok += 1;
        for (n, new) in parse_answer(&text) {
            if n < lo || n > hi {
                continue;
            }
            let old = &lines[n - 1].text;
            if new == *old {
                continue;
            }
            if accept_in(old, &new, russian) {
                fixes.insert(n, new);
            } else {
                stats.rejected += 1;
                log::info!("[polish] {}: правка строки {} отклонена: «{}» -> «{}»", meeting_id, n, old, new);
            }
        }
    }
    if chunks_ok == 0 {
        return Err("вычитка не удалась".to_string());
    }

    // Добор: реплики, где после вычитки осталось искажение из словаря встречи (модель с низким усилием пропускает
    // часть реплик, а кусок не знает, как имя записано в других кусках).
    let matcher = glossary.matcher();
    if !matcher.is_empty() {
        let current: Vec<String> =
            lines.iter().map(|l| fixes.get(&l.n).cloned().unwrap_or_else(|| l.text.clone())).collect();
        // Ещё - реплики, где вычитка восстановила имя из искажения («Серге и не сказал» -> «Сергей и не сказал»):
        // от искажения могли остаться лишние слова, которые переворачивают смысл.
        let raw: Vec<String> = lines.iter().map(|l| l.text.clone()).collect();
        let todo: Vec<usize> = lines
            .iter()
            .filter(|l| {
                let now = &current[l.n - 1];
                !now.trim().is_empty() && (matcher.has_wrong(now) || glossary.restored(&raw[l.n - 1], now))
            })
            .map(|l| l.n)
            .collect();
        if !todo.is_empty() {
            let (more, rejected, _) = fix_names_in_lines(
                &attempts[use_attempt..], title, glossary, lines, &current, &raw, &todo, russian, false,
            )
            .await;
            stats.rechecked = todo.len();
            stats.rejected += rejected;
            // Правка добора сверяется ещё и с исходником: числа и смысл - как распознано.
            for (n, new) in more {
                if accept_in(&lines[n - 1].text, &new, russian) {
                    fixes.insert(n, new);
                } else {
                    stats.rejected += 1;
                }
            }
            let left = lines
                .iter()
                .filter(|l| {
                    let t = fixes.get(&l.n).unwrap_or(&l.text);
                    !t.trim().is_empty() && matcher.has_wrong(t)
                })
                .count();
            log::info!("[polish] {}: добор по словарю - реплик {}, искажения остались в {}", meeting_id, todo.len(), left);
        }
    }

    for l in lines {
        let base = fixes.get(&l.n).cloned().unwrap_or_else(|| l.text.clone());
        let fixed = fix_terms(&base);
        if fixed != base || (fixes.contains_key(&l.n) && base != l.text) {
            fixes.insert(l.n, fixed);
        }
    }
    fixes.retain(|n, new| *new != lines[*n - 1].text);

    // Пишем одной транзакцией: прежняя вычитка стирается, новая ложится целиком.
    let mut tx = pool.begin().await.map_err(|e| e.to_string())?;
    sqlx::query("UPDATE transcripts SET polished = NULL WHERE meeting_id = ?")
        .bind(meeting_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    for (n, new) in &fixes {
        sqlx::query("UPDATE transcripts SET polished = ? WHERE id = ?")
            .bind(new)
            .bind(&lines[n - 1].id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        if new.is_empty() {
            stats.removed += 1;
        } else {
            stats.changed += 1;
        }
    }
    sqlx::query("UPDATE meetings SET polished_at = ? WHERE id = ?")
        .bind(chrono::Utc::now().to_rfc3339())
        .bind(meeting_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())?;
    log::info!(
        "[polish] {}: реплик {}, исправлено {}, убрано {}, отклонено {}, добор {}",
        meeting_id, stats.lines, stats.changed, stats.removed, stats.rejected, stats.rechecked
    );
    Ok(stats)
}

/// Встречи, которые вычитываются прямо сейчас: повторный запуск (резюме переделали, пока шла вычитка) ждать не будет.
static RUNNING: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Вычитка в фоновом задании резюме - параллельно с резюме: у резюме своя сверка написания по памяти и тот же словарь
/// встречи, ждать вычитку ему незачем. true - текст расшифровки изменился (тогда её надо заново отправить на сервер).
/// Открытый экран встречи узнаёт о вычитке событием "transcript-polished" и перечитывает реплики.
pub async fn polish_with_events<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    pool: &SqlitePool,
    meeting_id: &str,
    settings: &AiSummarySettings,
    glossary: &MeetingGlossary,
) -> bool {
    if !settings.polish {
        return false;
    }
    {
        let Ok(mut running) = RUNNING.lock() else { return false };
        if running.iter().any(|m| m == meeting_id) {
            log::info!("[polish] {}: уже вычитывается - второй запуск пропущен", meeting_id);
            return false;
        }
        running.push(meeting_id.to_string());
    }
    let result = polish_meeting(pool, meeting_id, settings, glossary).await;
    if let Ok(mut running) = RUNNING.lock() {
        running.retain(|m| m != meeting_id);
    }
    match result {
        Ok(st) => {
            let _ = app.emit(
                "transcript-polished",
                serde_json::json!({ "meeting_id": meeting_id, "changed": st.changed, "removed": st.removed }),
            );
            st.changed + st.removed > 0
        }
        Err(e) => {
            log::warn!("[polish] {}: вычитка пропущена: {}", meeting_id, e);
            false
        }
    }
}

/// После вычитки расшифровка на сервере устарела - отправляем заново: сервер кладёт новую версию рядом со старой
/// и показывает свежую. Как при обычном сохранении: только при включённой отправке, не для встреч «только
/// локально» (это проверяет upload_meeting_by_id) и не для скачанных с сервера чужих встреч (у них нет папки записи).
pub async fn upload_polished(pool: &SqlitePool, meeting_id: &str) {
    let settings = crate::insapp_server::load_settings(pool).await;
    if !settings.auto_upload || crate::insapp_server::get_api_key().is_empty() {
        return;
    }
    let folder: Option<(Option<String>,)> = sqlx::query_as("SELECT folder_path FROM meetings WHERE id = ?")
        .bind(meeting_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
    if folder.and_then(|(f,)| f).map_or(true, |f| f.trim().is_empty()) {
        return;
    }
    match crate::insapp_server_commands::upload_meeting_by_id(pool, meeting_id.to_string()).await {
        Ok(v) => log::info!("[polish] {}: вычитанная расшифровка на сервер: {}", meeting_id, v),
        Err(e) => log::warn!("[polish] {}: вычитанная расшифровка не ушла на сервер: {}", meeting_id, e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_only_json_between_markers() {
        let a = "Вот правки:\n<<<ВЫЧИТКА\n{\"n\": 3, \"text\": \"Функциональности со своей стороны.\"}\n\
                 {\"n\": 7, \"text\": \"\"},\nне json\n{\"n\": \"x\", \"text\": \"y\"}\nВЫЧИТКА>>>\n{\"n\": 9, \"text\": \"за метками\"}";
        assert_eq!(
            parse_answer(a),
            vec![(3, "Функциональности со своей стороны.".to_string()), (7, String::new())]
        );
        assert!(parse_answer("{\"n\": 1, \"text\": \"без меток\"}").is_empty());
    }

    #[test]
    fn accepts_real_fixes() {
        assert!(accept("ф ф ф ф ф ф ф ф ф функциональности своей страны.", "Функциональности со своей стороны."));
        assert!(accept("Мы даём вам опишку и тестовые креды.", "Мы даём вам API и тестовые креды."));
        assert!(accept("Ну вот, как бы, да.", "Да."));
        // Удалить можно только мусор.
        assert!(accept("В В В В В В В", ""));
        assert!(accept("Угу, ну.", ""));
        assert!(accept("Ииии, ну то есть.", ""));
        assert!(accept("If I might.", ""));
        assert!(accept("Even that uh", ""));
        // А реплику с осмысленными словами после мусора - нет (проба 14.10).
        assert!(!accept("ф ф ф ф ф ф ф ф ф функциональности своей страны.", ""));
        // В английской встрече английская реплика - не мусор.
        assert!(!accept_in("Let us agree on the launch date.", "", false));
    }

    #[test]
    fn rejects_cut_sentences() {
        // Проба 14.10 (Haiku): вторая половина реплики выброшена.
        assert!(!accept(
            "Дай дам чуть-чуть контекст по встрече с партнёром. Смотри, мы с ними изначально сами встречались, договаривались. Они хотели с нами запускать витрину.",
            "Дам чуть-чуть контекст по встрече с партнёром."
        ));
        assert!(!accept(
            "Вот, смотри, как вообще глобально работает система отчётов бэкандовой. У нее есть разные модули.",
            "Вот, смотри, как вообще глобально работает система отчётов бэкенда."
        ));
        // А мусор и паразиты убирать можно.
        assert!(accept(
            "Вы обсуждали с С С С С С С С С С Петром, и на встрече была этот вопрос",
            "Вы обсуждали это с Петром, и на встрече был этот вопрос."
        ));
    }

    #[test]
    fn numbers_and_latin_terms_are_not_lost_meaning() {
        // Проба 14.10 (Sonnet): верная правка, которую прежняя проверка отбрасывала.
        assert!(accept(
            "Правильно ли я услышал, что релиз для Фрэндс энд Фэмили не выйдет точно до двадцать третьего числа?",
            "Правильно ли я услышал, что релиз для Friends and Family не выйдет точно до 23 числа?"
        ));
        assert!(accept(
            "что мы на Фрэндс энд Фэмили сможем открыться там, условно говоря, за двадцать дней до готовности к задачу конкурент.",
            "что мы на Friends and Family сможем открыться там, условно говоря, за 20 дней до готовности к задаче конкретно."
        ));
    }

    #[test]
    fn api_slang_becomes_api() {
        assert_eq!(fix_terms("Мы с ними на связи, они нам опишку дали."), "Мы с ними на связи, они нам API дали.");
        assert_eq!(fix_terms("Нам опиху не дают, Апишки нет, партнёрское апи есть"), "Нам API не дают, API нет, партнёрское API есть");
        // Обычные слова не трогаем.
        assert_eq!(fix_terms("описка в договоре, пишите в чат, апельсин"), "описка в договоре, пишите в чат, апельсин");
    }

    #[test]
    fn takes_fixes_from_answer_cut_at_the_top() {
        let a = "{\"n\": 244, \"text\": \"Ой, окей, ладно.\"}\n{\"n\": 250, \"text\": \"\"}\nВЫЧИТКА>>>";
        assert_eq!(parse_answer(a), vec![(244, "Ой, окей, ладно.".to_string()), (250, String::new())]);
    }

    #[test]
    fn rejects_additions_and_lost_meaning() {
        // Дописано от себя.
        assert!(!accept("Да, давай.", "Да, давай созвонимся в четверг и обсудим условия с партнёром подробно."));
        // Длинная мысль выброшена.
        assert!(!accept(
            "Нам потребуется до конца этой недели время, край до начала следующей, чтобы собрать демо-стенд.",
            ""
        ));
        assert!(!accept(
            "Нам потребуется до конца этой недели время, край до начала следующей, чтобы собрать демо-стенд.",
            "Нужна неделя."
        ));
    }

    #[test]
    fn prompt_lists_lines_with_numbers_and_names() {
        let lines = vec![
            Line { n: 1, id: "a".into(), time: "00:05".into(), who: Some("Анна Смирнова".into()), text: "Привет".into() },
            Line { n: 2, id: "b".into(), time: "00:07".into(), who: None, text: "Да".into() },
        ];
        let p = build_prompt("Техничка", "Вы, Анна Смирнова", "", &lines);
        assert!(p.contains("встречи «Техничка»"));
        assert!(p.contains("Участники встречи: Вы, Анна Смирнова."));
        assert!(!p.contains("Словарь этой встречи"));
        assert!(p.ends_with("[1] 00:05 Анна Смирнова: Привет\n[2] 00:07 Да\n"));
        // Словарь встречи - перед репликами.
        let p = build_prompt("Техничка", "Вы", "Сергей ← Серге, сер гей", &lines);
        let at = p.find("Сергей ← Серге, сер гей").expect("словарь в промпте");
        assert!(at < p.find("[1] 00:05").unwrap());
    }

    #[test]
    fn yo_is_e_when_comparing() {
        // Проба 19.11: «идет» -> «идёт», «обон плату» -> «абонплату» - правка отклонялась как потеря смысла.
        assert!(accept(
            "Сколько это все стоит? Я понимаю, что весь платеж идет в обон плату.",
            "Сколько это всё стоит? Я понимаю, что весь платёж идёт в абонплату."
        ));
    }

    #[test]
    fn pronouns_do_not_swap() {
        // Проба 19.11 (встреча с партнёром): «нашу ... у нас» -> «вашу ... у вас».
        assert!(!accept(
            "При этом мы готовы повторить нашу схему, как у нас асага там и каска со скидкой за.",
            "При этом мы готовы повторить вашу схему, как у вас ОСАГО там и каско со скидкой за."
        ));
        assert!(accept(
            "При этом мы готовы повторить нашу схему, как у нас асага там и каска со скидкой за.",
            "При этом мы готовы повторить нашу схему, как у нас ОСАГО и каско со скидкой."
        ));
        // Убрать повтор местоимения можно.
        assert!(pronouns_kept("я я думаю, что мы успеем", "я думаю, что мы успеем"));
    }

    #[test]
    fn name_fix_brings_no_other_words() {
        let g = MeetingGlossary {
            terms: vec![crate::meeting_glossary::Term { right: "Анатолий".into(), wrong: vec!["Анатоли".into(), "сана толем".into()] }],
            speakers: vec![],
        };
        assert!(adds_only_names("Иван созвонится тогда с Анатоли насчёт сроков.", "Иван созвонится тогда с Анатолием насчёт сроков.", &g));
        assert!(adds_only_names("тогда сана толем насчёт", "тогда с Анатолием насчёт", &g));
        assert!(adds_only_names("Анат не придёт.", "Анатолий придёт?", &g));
        // Проба 19.11: вместе с именем вернулись паразиты из распознанного текста.
        assert!(!adds_only_names("Иван созвонится тогда с Анатоли насчёт сроков.", "Вот, Иван созвонится тогда с Анатолием насчёт сроков.", &g));
        assert!(!adds_only_names("Кажется, насколько я знаю, там Анатоли.", "Кажется, я вот, ну, как бы, насколько я знаю, да, там Анатолий.", &g));
    }

    #[test]
    fn recheck_prompt_modes() {
        let auto = recheck_prompt("Встреча", "Сергей ← Серге", false);
        assert!(auto.contains("Сергей ← Серге"));
        assert!(auto.contains("значит другое"));
        assert!(!auto.contains("Пользователь сам указал"));
        let user = recheck_prompt("Встреча", "Сергей ← Серге", true);
        assert!(!user.contains("значит другое"));
        assert!(user.contains("Пользователь сам указал"));
    }

    #[test]
    fn numbers_cannot_change() {
        // Случай 19.11: распознанное число заменено другим - число выдумано.
        assert!(!accept(
            "и готовность Анатоли выделять проект 3-3 часа в неделю.",
            "И готовность Анатолия выделять проекту 2-3 часа в неделю."
        ));
        assert!(accept(
            "и готовность Анатоли выделять проект 3-3 часа в неделю.",
            "И готовность Анатолия выделять проекту 3-3 часа в неделю."
        ));
        // Число словами можно записать цифрами.
        assert!(numbers_ok("до двадцать третьего числа", "до 23 числа"));
        assert!(numbers_ok("за двадцать дней", "за 20 дней"));
        assert!(numbers_ok("в две тысячи двадцать шестом году", "в 2026 году"));
        assert!(numbers_ok("около трёхсот тысяч", "около 300 тысяч"));
        assert!(numbers_ok("полтора миллиона", "1,5 млн"));
        assert!(numbers_ok("порядка 3 000 000 рублей", "порядка 3000000 рублей"));
        // Число не пропадает и не появляется из ниоткуда.
        assert!(!numbers_ok("в 2024 году", "в году"));
        assert!(!numbers_ok("примерно двадцать", "примерно 25"));
        assert!(!numbers_ok("120 ляммов", "220 ляммов"));
        // Цифры в названиях - не числа: B2B, 1С; «Теле 2» -> «Теле2» - то же число.
        assert!(numbers_ok("бэ ту бэ продажи через один эс", "B2B-продажи через 1С"));
        assert!(numbers_ok("повторить в Теле 2.", "повторить в Теле2."));
        // Обычные слова - не числа: «семья», «пятница», «сторона», «вторник».
        assert!(word_numbers("семья в пятницу со стороны во вторник").is_empty());
    }
}
