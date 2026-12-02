//! Словарь встречи: как пишутся имена и названия, которые распознавание исказило, - один на всю встречу.
//!
//! Случай 19.11.2026 (встреча на 711 реплик): один человек записан семью способами - верно в двух местах, в остальных
//! искажениями вроде «Анатоли», «Анат», «сана толем», «к Натолю». Вычитка привела часть к короткой форме (не к полной),
//! часть не тронула, резюме писало искажённое имя. Причина: вычитка видит встречу кусками по 150 реплик, резюме
//! пишется параллельно - общего представления, как пишется каждое имя, ни у кого нет. Полная форма при этом была
//! в самой встрече.
//!
//! Поэтому до вычитки и резюме - один проход по всей встрече: какие имена, компании, продукты и термины в ней
//! искажены, как они пишутся правильно (по памяти пользователя, иначе по самой полной форме из встречи) и какими
//! кусками текста записаны. Словарь получают все куски вычитки и резюме; по нему же находятся реплики, где искажение
//! осталось после вычитки (добор), и проверяется резюме. Заодно - кто из «Собеседников» кто, если это ясно из
//! разговора (к нему обращаются по имени, и отвечает он): имя ставится метке, у которой имени нет.
//!
//! Модель только предлагает: искажение, которого нет в тексте встречи, и правильные падежные формы отбрасываются;
//! правки реплик проходят те же проверки, что вычитка (transcript_polish::accept_in - смысл и числа не меняются).
//! Пары «было -> стало», которые пользователь исправил сам («Исправить везде»), запоминаются (user_terms) и
//! попадают в словарь следующих встреч.

use crate::pty_terminal_commands::AiSummarySettings;
use crate::transcript_polish::{self, Line};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;

/// Терминов в словаре не больше - остальное (если модель перечислила полвстречи) не нужно.
const MAX_TERMS: usize = 40;
/// Искажений одного названия не больше.
const MAX_WRONG: usize = 12;
/// Длина названия и искажения (знаков).
const MAX_LEN: usize = 60;
/// Очень длинная встреча: словарь собирается по первым ~200 тысячам знаков (часа три разговора).
const MAX_CHARS: usize = 200_000;

const PROMPT: &str = "Ниже расшифровка встречи «{title}» целиком. Её делало распознавание речи на слух, поэтому имена \
людей, названия компаний, партнёров, продуктов и термины в ней искажены, и одно и то же имя или название может быть \
записано по-разному в разных местах. Участники встречи: {people}.

РЕЖИМ: работа делается в фоне, собеседника нет - не задавай вопросов и не пиши ничего, кроме ответа в формате ниже.

Составь словарь этой встречи: по нему всю расшифровку и протокол встречи приведут к одному правильному написанию.
1. Найди имена людей, названия компаний, партнёров, продуктов, сервисов и термины, которые в расшифровке записаны \
по-разному или с ошибкой распознавания. То, что везде записано одинаково и правильно, в словарь не включай.
2. Правильное написание бери из твоей памяти и инструкций (CLAUDE.md, AGENTS.md, память проекта, списки правильного \
написания). Если там его нет - из самой встречи: если хотя бы в одном месте имя или название распознано полностью и \
правильно, это и есть правильная форма. Имя человека пиши полностью и в именительном падеже («Сергей», а не «Серге»).
3. В «wrong» перечисли искажения ровно так, как они написаны в расшифровке: только сам искажённый кусок - слово или \
несколько слов, в которые превратилось имя («Серге», «сер гей», «к Сергю»), без соседних слов, которые распознаны \
верно. Бывает, что часть имени распознана отдельным словом («Серг и не сказал» вместо «Сергей сказал») - тогда \
искажение это «Серг и не». Правильно написанные формы в любом падеже («с Сергеем», «Сергея») - не искажения.
4. Не угадывай: включай искажение, только если правильное имя или название прямо звучит в этой встрече (хотя бы \
раз записано верно) или есть в твоей памяти и инструкциях, и искажение звучит похоже. Фамилию не заменяй именем, \
одного человека не путай с другим, продукт - с компанией. Обычные слова, которые ничего не искажают, не включай.
{user}
Правила из памяти о формате ответов в чате здесь не действуют: формат задаёт этот запрос.
Ответ - один JSON между строками <<<СЛОВАРЬ и СЛОВАРЬ>>>, без пояснений:
{\"terms\": [{\"right\": \"правильное написание\", \"wrong\": [\"искажение, как в тексте\"]}]}
Нет искажений - \"terms\": [].

Расшифровка:
";

/// Имя или название: правильное написание и искажения - ровно как они записаны в расшифровке.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Term {
    pub right: String,
    #[serde(default)]
    pub wrong: Vec<String>,
}

/// Кто из «Собеседников» кто - по разговору.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SpeakerGuess {
    pub label: String,
    pub name: String,
    #[serde(default)]
    pub why: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MeetingGlossary {
    #[serde(default)]
    pub terms: Vec<Term>,
    #[serde(default)]
    pub speakers: Vec<SpeakerGuess>,
}

/// Поиск искажений в тексте: регулярное выражение на каждое название (целые слова, без учёта регистра).
pub struct Matcher {
    /// (правильное написание, искажения, само правильное написание - его места в тексте не считаются искажением).
    items: Vec<(String, regex::Regex, Option<regex::Regex>)>,
}

impl Matcher {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn has_wrong(&self, text: &str) -> bool {
        !self.found(text).is_empty()
    }

    /// Найденные искажения: (правильное написание, кусок текста). Кусок внутри правильного написания («сравни» в
    /// «сравни.ру») - не искажение.
    pub fn found(&self, text: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for (right, re, right_re) in &self.items {
            let ok: Vec<(usize, usize)> =
                right_re.as_ref().map(|r| r.find_iter(text).map(|m| (m.start(), m.end())).collect()).unwrap_or_default();
            for m in re.find_iter(text) {
                if ok.iter().any(|(a, b)| m.start() < *b && *a < m.end()) {
                    continue;
                }
                out.push((right.clone(), m.as_str().to_string()));
            }
        }
        out
    }
}

/// Выражение «любое из искажений целым словом»: пробелы внутри искажения - любые пробелы, длинные варианты первыми.
fn variants_regex(variants: &[String]) -> Option<regex::Regex> {
    let mut parts: Vec<String> = variants
        .iter()
        .map(|v| v.split_whitespace().map(regex::escape).collect::<Vec<_>>().join(r"\s+"))
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        return None;
    }
    parts.sort_by_key(|p| std::cmp::Reverse(p.chars().count()));
    regex::Regex::new(&format!(r"(?i)\b(?:{})\b", parts.join("|"))).ok()
}

impl MeetingGlossary {
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    /// Для промптов: по строке на название «правильно ← искажения».
    pub fn prompt_lines(&self) -> String {
        self.terms
            .iter()
            .map(|t| format!("{} ← {}", t.right, t.wrong.join(", ")))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Собеседники, узнанные по разговору, - для сверки резюме: «Собеседник 1 - это Иван».
    pub fn speaker_lines(&self) -> String {
        self.speakers.iter().map(|s| format!("{} - это {}", s.label, s.name)).collect::<Vec<_>>().join("\n")
    }

    /// Вычитка восстановила в реплике имя из словаря: в тексте `now` оно есть (в любом падеже), а в распознанном
    /// `raw` его не было. Такие реплики идут в добор - от искажения могли остаться лишние слова.
    pub fn restored(&self, raw: &str, now: &str) -> bool {
        self.terms.iter().any(|t| {
            let forms: Vec<String> = declensions(&t.right);
            variants_regex(&forms).map_or(false, |re| re.is_match(now) && !re.is_match(raw))
        })
    }

    pub fn matcher(&self) -> Matcher {
        Matcher {
            items: self
                .terms
                .iter()
                .filter_map(|t| {
                    variants_regex(&t.wrong).map(|re| (t.right.clone(), re, variants_regex(&declensions(&t.right))))
                })
                .collect(),
        }
    }

    /// Добавить пары, которые пользователь исправлял сам, - те, что есть в тексте этой встречи.
    pub fn merge_user_terms(&mut self, user: &[Term], text: &str) {
        for u in user {
            let found: Vec<String> = u
                .wrong
                .iter()
                .filter(|w| variants_regex(&[(*w).clone()]).map_or(false, |re| re.is_match(text)))
                .cloned()
                .collect();
            if found.is_empty() {
                continue;
            }
            add_term(&mut self.terms, &u.right, found);
        }
    }
}

/// Добавить название (или искажения к уже известному), без повторов.
fn add_term(terms: &mut Vec<Term>, right: &str, wrong: Vec<String>) {
    let key = right.trim().to_lowercase();
    if let Some(t) = terms.iter_mut().find(|t| t.right.trim().to_lowercase() == key) {
        for w in wrong {
            if !t.wrong.iter().any(|x| x.to_lowercase() == w.to_lowercase()) && t.wrong.len() < MAX_WRONG {
                t.wrong.push(w);
            }
        }
    } else if terms.len() < MAX_TERMS {
        terms.push(Term { right: right.trim().to_string(), wrong });
    }
}

fn is_cyrillic(c: char) -> bool {
    ('а'..='я').contains(&c) || ('А'..='Я').contains(&c) || c == 'ё' || c == 'Ё'
}

/// Правильные падежные формы одного слова (имени): модель иногда пишет их в «wrong» - это не искажения.
/// «Анатолий» -> анатолия, анатолию, анатолием, анатолии; «Иван» -> ивана, ивану, иваном, иване; «Вера» -> веры, вере, веру, верой.
pub fn declensions(right: &str) -> Vec<String> {
    declensions_with(right, true)
}

/// То же; `plural = false` - без форм множественного числа («Лещинов», «Лещинам»): для сравнения звучания они лишние
/// и делают похожими разные фамилии («Лисанов» и «Лещинов»).
fn declensions_with(right: &str, plural: bool) -> Vec<String> {
    let r = right.trim().to_lowercase();
    let mut out = vec![r.clone()];
    let chars: Vec<char> = r.chars().collect();
    let n = chars.len();
    if n < 3 || r.contains(char::is_whitespace) || !chars.iter().all(|c| is_cyrillic(*c) || *c == '-') {
        return out;
    }
    let stem = |k: usize| chars[..n - k].iter().collect::<String>();
    let mut add = |base: String, ends: &[&str]| {
        for e in ends {
            out.push(format!("{}{}", base, e));
        }
    };
    if r.ends_with("ий") {
        add(stem(2), &["ия", "ию", "ием", "ии"]);
    } else if r.ends_with("ей") || r.ends_with("ай") || r.ends_with("ой") || r.ends_with("уй") {
        add(stem(1), &["я", "ю", "ем", "е"]);
    } else if r.ends_with("ья") || r.ends_with("ия") {
        add(stem(1), &["и", "е", "ю", "ей"]);
    } else if r.ends_with('а') {
        add(stem(1), &["ы", "и", "е", "у", "ой", "ою"]);
    } else if r.ends_with('я') {
        add(stem(1), &["и", "е", "ю", "ей", "ёй"]);
    } else if r.ends_with('ь') {
        add(stem(1), &["я", "ю", "ем", "е", "и"]);
    } else if !"аеёиоуыэюя".contains(chars[n - 1]) {
        add(r.clone(), &["а", "у", "ом", "е"]);
        if plural {
            add(r.clone(), &["ы", "ов", "ам", "ами", "ах"]);
        }
    }
    out
}

/// Класс согласного звука: звонкие и глухие пары вместе, латиница - в те же классы. По согласным сравнивается,
/// звучит ли искажение похоже на правильное написание.
fn sound_class(c: char) -> Option<char> {
    Some(match c {
        'б' | 'п' | 'b' | 'p' => 'П',
        'в' | 'ф' | 'v' | 'f' | 'w' => 'Ф',
        'г' | 'к' | 'х' | 'g' | 'k' | 'c' | 'q' | 'h' => 'К',
        'д' | 'т' | 'd' | 't' => 'Т',
        'ж' | 'ш' | 'щ' | 'ч' | 'j' => 'Ш',
        'з' | 'с' | 'ц' | 'z' | 's' => 'С',
        'л' | 'l' => 'Л',
        'м' | 'm' => 'М',
        'н' | 'n' => 'Н',
        'р' | 'r' => 'Р',
        _ => return None,
    })
}

/// Согласные слова по классам, без повторов подряд: «сана толем» -> С Н Т Л М, «Анатолий» -> Н Т Л, «Yandex» -> Н Т К С.
fn consonants(s: &str) -> Vec<char> {
    let c: Vec<char> = s.to_lowercase().chars().collect();
    let mut out: Vec<char> = Vec::new();
    let push = |k: char, out: &mut Vec<char>| {
        if out.last() != Some(&k) {
            out.push(k);
        }
    };
    let mut i = 0;
    while i < c.len() {
        let pair = (c[i], c.get(i + 1).copied());
        let (classes, step): (&[char], usize) = match pair {
            ('p', Some('h')) => (&['Ф'], 2),
            ('c', Some('h')) | ('s', Some('h')) | ('z', Some('h')) => (&['Ш'], 2),
            ('t', Some('h')) => (&['Т'], 2),
            ('k', Some('h')) => (&['К'], 2),
            ('t', Some('s')) => (&['С'], 2),
            ('x', _) => (&['К', 'С'], 1),
            _ => (&[], 1),
        };
        if classes.is_empty() {
            if let Some(k) = sound_class(c[i]) {
                push(k, &mut out);
            }
        } else {
            for k in classes {
                push(*k, &mut out);
            }
        }
        i += step;
    }
    out
}

fn lcs(a: &[char], b: &[char]) -> usize {
    let mut dp = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            dp[i][j] = if a[i - 1] == b[j - 1] { dp[i - 1][j - 1] + 1 } else { dp[i - 1][j].max(dp[i][j - 1]) };
        }
    }
    dp[a.len()][b.len()]
}

/// Звучит ли искажение похоже на правильное написание (в каком-нибудь падеже): общие согласные по порядку, начиная
/// с первого согласного правильного написания, - не меньше 65% и в одном, и в другом. Отсекает догадки модели вроде
/// «Сидарова» -> Михаил, «Гольше» -> Анатолий, «Угор» -> Ира (проба 19.11), пропускает «сана толем», «Анат», «к Натолю»
/// -> Анатолий, «Yandex» -> Яндекс.
pub fn sounds_alike(wrong: &str, right: &str) -> bool {
    // Общие слова не в счёт: «Иван Сидоров» и «Иван Смирнов» похожи только именем, сравниваются фамилии (проба 19.11).
    let low = |s: &str| s.split_whitespace().map(|w| w.to_lowercase()).collect::<Vec<_>>();
    let (ww, rw) = (low(wrong), low(right));
    if ww.len() > 1 || rw.len() > 1 {
        let common: Vec<&String> = ww.iter().filter(|w| rw.contains(w)).collect();
        if !common.is_empty() {
            let w_rest: Vec<&String> = ww.iter().filter(|w| !common.contains(w)).collect();
            let r_rest: Vec<&String> = rw.iter().filter(|w| !common.contains(w)).collect();
            if w_rest.is_empty() || r_rest.is_empty() {
                return false;
            }
            let join = |v: &[&String]| v.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(" ");
            return sounds_alike(&join(&w_rest), &join(&r_rest));
        }
    }
    let a = consonants(wrong);
    declensions_with(right, false).iter().any(|form| {
        let b = consonants(form);
        if a.is_empty() || b.is_empty() {
            return a.len() <= 1 && b.len() <= 1;
        }
        let anchored = a
            .iter()
            .enumerate()
            .filter(|(_, c)| **c == b[0])
            .map(|(j, _)| 1 + lcs(&a[j + 1..], &b[1..]))
            .max()
            .unwrap_or(0) as f64;
        anchored / b.len() as f64 >= 0.65 && anchored / a.len() as f64 >= 0.65
    })
}

/// Слово из латиницы и кириллицы вперемешку («OАПИ») - не написание, а ошибка модели.
fn mixed_script(s: &str) -> bool {
    s.split(|c: char| !c.is_alphabetic()).any(|w| w.chars().any(|c| c.is_ascii_alphabetic()) && w.chars().any(is_cyrillic))
}

/// Проверить ответ модели: искажения - только те, что есть в тексте встречи, звучат похоже на правильное написание
/// и не являются правильными формами; без повторов.
pub fn clean(raw: MeetingGlossary, text: &str) -> MeetingGlossary {
    let mut terms: Vec<Term> = Vec::new();
    for t in raw.terms {
        let right = t.right.trim().to_string();
        if right.is_empty()
            || right.chars().count() > MAX_LEN
            || !right.chars().any(|c| c.is_alphabetic())
            || mixed_script(&right)
        {
            continue;
        }
        let forms = declensions(&right);
        let mut wrong: Vec<String> = Vec::new();
        for w in t.wrong {
            let w = w
                .trim()
                .trim_matches(|c: char| c.is_ascii_punctuation() || c == '«' || c == '»' || c == '…')
                .trim()
                .to_string();
            let wl = w.to_lowercase();
            if w.is_empty() || w.chars().count() > MAX_LEN || !w.chars().any(|c| c.is_alphabetic()) {
                continue;
            }
            // Правильная форма (в том числе в другом падеже или другим регистром) - не искажение.
            if forms.contains(&wl) || wl == right.to_lowercase() || wrong.iter().any(|x| x.to_lowercase() == wl) {
                continue;
            }
            if !sounds_alike(&w, &right) {
                log::info!("[glossary] искажение «{}» не похоже на «{}» - не беру", w, right);
                continue;
            }
            if variants_regex(&[w.clone()]).map_or(false, |re| re.is_match(text)) {
                wrong.push(w);
            }
        }
        if !wrong.is_empty() {
            add_term(&mut terms, &right, wrong);
        }
    }
    // Один и тот же кусок текста не может искажать два разных названия - такой убираем у обоих.
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for t in &terms {
        for w in &t.wrong {
            *seen.entry(w.to_lowercase()).or_default() += 1;
        }
    }
    for t in terms.iter_mut() {
        t.wrong.retain(|w| seen.get(&w.to_lowercase()).copied().unwrap_or(0) < 2);
    }
    terms.retain(|t| !t.wrong.is_empty());

    let mut speakers: Vec<SpeakerGuess> = raw.speakers.into_iter().filter_map(clean_speaker).collect();
    // Одно имя двум собеседникам - неясно, кто есть кто: не ставим никому.
    let names: Vec<String> = speakers.iter().map(|s| s.name.to_lowercase()).collect();
    speakers.retain(|s| names.iter().filter(|n| **n == s.name.to_lowercase()).count() == 1);
    speakers.dedup_by(|a, b| a.label == b.label);
    MeetingGlossary { terms, speakers }
}

fn clean_speaker(s: SpeakerGuess) -> Option<SpeakerGuess> {
    let n = s.label.trim().strip_prefix("Собеседник")?.trim().to_string();
    if n.is_empty() || !n.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let name = s.name.trim().trim_matches(|c: char| !c.is_alphabetic()).to_string();
    let words: Vec<&str> = name.split_whitespace().collect();
    if words.is_empty() || words.len() > 3 || name.chars().count() > 40 {
        return None;
    }
    let looks_like_name = words.iter().all(|w| {
        w.chars().next().map_or(false, |c| c.is_uppercase()) && w.chars().all(|c| c.is_alphabetic() || c == '-')
    });
    if !looks_like_name || ["вы", "я", "собеседник"].contains(&name.to_lowercase().as_str()) || s.why.trim().is_empty() {
        return None;
    }
    Some(SpeakerGuess { label: format!("Собеседник {}", n), name, why: s.why.trim().chars().take(300).collect() })
}

/// Словарь из ответа модели: JSON между метками (бывает в ограждении ```json); без меток - пустой.
pub fn parse_answer(answer: &str, text: &str) -> MeetingGlossary {
    let Some(start) = answer.find("<<<СЛОВАРЬ").map(|i| i + "<<<СЛОВАРЬ".len()) else {
        return MeetingGlossary::default();
    };
    let end = answer[start..].rfind("СЛОВАРЬ>>>").map(|i| i + start).unwrap_or(answer.len());
    let body = &answer[start..end];
    let (Some(a), Some(b)) = (body.find('{'), body.rfind('}')) else {
        return MeetingGlossary::default();
    };
    if b < a {
        return MeetingGlossary::default();
    }
    match serde_json::from_str::<MeetingGlossary>(&body[a..=b]) {
        Ok(raw) => clean(raw, text),
        Err(e) => {
            log::warn!("[glossary] ответ модели не разобран: {}", e);
            MeetingGlossary::default()
        }
    }
}

pub fn build_prompt(title: &str, people: &str, lines: &[Line], user: &[Term]) -> String {
    let user_block = if user.is_empty() {
        String::new()
    } else {
        let pairs = user
            .iter()
            .take(200)
            .map(|t| format!("{} ← {}", t.right, t.wrong.join(", ")))
            .collect::<Vec<_>>()
            .join("\n");
        format!(
            "5. Эти написания пользователь раньше исправлял сам (правильно ← как было). Если они есть в расшифровке, \
             включи их в словарь:\n{}\n",
            pairs
        )
    };
    let mut s = PROMPT.replace("{title}", title).replace("{people}", people).replace("{user}", &user_block);
    let mut used = 0usize;
    for l in lines.iter().filter(|l| !l.text.trim().is_empty()) {
        let row = match &l.who {
            Some(who) => format!("{} {}: {}\n", l.time, who, l.text),
            None => format!("{} {}\n", l.time, l.text),
        };
        used += row.chars().count();
        if used > MAX_CHARS {
            break;
        }
        s.push_str(&row);
    }
    s
}

const KV_USER_TERMS: &str = "user_terms";

fn kv_glossary(meeting_id: &str) -> String {
    format!("glossary:{}", meeting_id)
}

async fn kv_get(pool: &SqlitePool, key: &str) -> Option<String> {
    crate::insapp_server::ensure_kv_table(pool).await.ok()?;
    sqlx::query_as::<_, (String,)>("SELECT value FROM insapp_kv WHERE key = ?")
        .bind(key)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .map(|(v,)| v)
}

async fn kv_set(pool: &SqlitePool, key: &str, value: &str) -> Result<(), String> {
    crate::insapp_server::ensure_kv_table(pool).await.map_err(|e| e.to_string())?;
    sqlx::query("INSERT INTO insapp_kv (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value")
        .bind(key)
        .bind(value)
        .execute(pool)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub async fn save(pool: &SqlitePool, meeting_id: &str, g: &MeetingGlossary) {
    if let Ok(json) = serde_json::to_string(g) {
        if let Err(e) = kv_set(pool, &kv_glossary(meeting_id), &json).await {
            log::warn!("[glossary] {}: словарь не сохранён: {}", meeting_id, e);
        }
    }
}

pub async fn load(pool: &SqlitePool, meeting_id: &str) -> Option<MeetingGlossary> {
    serde_json::from_str(&kv_get(pool, &kv_glossary(meeting_id)).await?).ok()
}

/// Пары, которые пользователь исправлял сам (на этом компьютере).
pub async fn user_terms(pool: &SqlitePool) -> Vec<Term> {
    kv_get(pool, KV_USER_TERMS).await.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
}

/// Запомнить исправление «было -> стало» для следующих встреч.
pub async fn remember_term(pool: &SqlitePool, right: &str, wrong: &[String]) -> Result<(), String> {
    let mut terms = user_terms(pool).await;
    let wrong: Vec<String> = wrong
        .iter()
        .map(|w| w.trim().to_string())
        .filter(|w| !w.is_empty() && w.to_lowercase() != right.trim().to_lowercase())
        .collect();
    if right.trim().is_empty() || wrong.is_empty() {
        return Ok(());
    }
    let key = right.trim().to_lowercase();
    match terms.iter_mut().find(|t| t.right.trim().to_lowercase() == key) {
        Some(t) => {
            for w in wrong {
                if !t.wrong.iter().any(|x| x.to_lowercase() == w.to_lowercase()) {
                    t.wrong.push(w);
                }
            }
        }
        None => terms.push(Term { right: right.trim().to_string(), wrong }),
    }
    kv_set(pool, KV_USER_TERMS, &serde_json::to_string(&terms).map_err(|e| e.to_string())?).await
}

/// Собрать словарь встречи моделью. Ничего не вышло (нет Claude, отказ, пустой ответ) - пустой словарь,
/// вычитка и резюме идут как раньше.
pub async fn build(pool: &SqlitePool, meeting_id: &str, settings: &AiSummarySettings) -> MeetingGlossary {
    if !matches!(settings.provider.as_str(), "claude" | "codex") {
        return MeetingGlossary::default();
    }
    let m = match transcript_polish::load_lines(pool, meeting_id, false).await {
        Ok(m) if m.lines.len() >= transcript_polish::MIN_LINES => m,
        _ => return MeetingGlossary::default(),
    };
    let text: String = m.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n");
    let user = user_terms(pool).await;
    let prompt = build_prompt(&m.title, &m.people, &m.lines, &user);
    // Усилие medium: проба 19.11 на часовой встрече - low за 10 с нашёл 7 названий и не узнал собеседника, medium за
    // ~2 минуты - 15 названий и собеседника по имени. Резюме словарь не ждёт (берёт на сверке), поэтому 2 минуты не
    // задерживают его.
    let effort = std::env::var("INSAPP_GLOSSARY_EFFORT").unwrap_or_else(|_| "medium".to_string());
    let attempts = transcript_polish::attempts_with_effort(settings, &effort);
    let started = std::time::Instant::now();
    let mut g = match transcript_polish::run_first_ok(&attempts, &prompt).await {
        Ok((_, answer)) => parse_answer(&answer, &text),
        Err(e) => {
            log::warn!("[glossary] {}: словарь не собран: {}", meeting_id, e);
            MeetingGlossary::default()
        }
    };
    g.merge_user_terms(&user, &text);
    log::info!(
        "[glossary] {}: названий {}, искажений {}, собеседников по разговору {} за {:.0} с",
        meeting_id,
        g.terms.len(),
        g.terms.iter().map(|t| t.wrong.len()).sum::<usize>(),
        g.speakers.len(),
        started.elapsed().as_secs_f64()
    );
    g
}

/// Подписать собеседников без имени по разговору. Имена, которые дал пользователь или узнал голос, главнее;
/// имя, которое уже стоит у другого участника этой встречи, или имя самого пользователя - не ставим.
pub async fn apply_speakers(pool: &SqlitePool, meeting_id: &str, g: &MeetingGlossary) -> usize {
    if g.speakers.is_empty() {
        return 0;
    }
    let named: Vec<(String, String)> =
        crate::database::repositories::transcript::TranscriptsRepository::get_speaker_names(pool, meeting_id)
            .await
            .unwrap_or_default();
    let present: Vec<(String,)> =
        sqlx::query_as("SELECT DISTINCT speaker FROM transcripts WHERE meeting_id = ? AND speaker IS NOT NULL")
            .bind(meeting_id)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
    // Имя должно звучать во встрече (в любом падеже) - выдуманное имя не ставим.
    let text: String = sqlx::query_as::<_, (String,)>(
        "SELECT COALESCE(polished, transcript) FROM transcripts WHERE meeting_id = ?",
    )
    .bind(meeting_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|(t,)| t)
    .collect::<Vec<_>>()
    .join("\n");
    let me_first = crate::insapp_server::get_full_name()
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_lowercase();
    let mut count = 0;
    for s in &g.speakers {
        let Some(n) = s.label.strip_prefix("Собеседник ") else { continue };
        let key = format!("system_{}", n);
        let first = s.name.split_whitespace().next().unwrap_or("").to_lowercase();
        let said = variants_regex(&declensions(&first)).map_or(false, |re| re.is_match(&text));
        if !said
            || !present.iter().any(|(k,)| *k == key)
            || named.iter().any(|(k, _)| *k == key)
            || named.iter().any(|(_, name)| name.trim().to_lowercase() == s.name.to_lowercase())
            || (!me_first.is_empty() && first == me_first)
        {
            continue;
        }
        let r = sqlx::query(
            "INSERT INTO speaker_names (meeting_id, speaker_key, display_name) VALUES (?, ?, ?)
             ON CONFLICT(meeting_id, speaker_key) DO NOTHING",
        )
        .bind(meeting_id)
        .bind(&key)
        .bind(&s.name)
        .execute(pool)
        .await;
        if matches!(r, Ok(ref done) if done.rows_affected() > 0) {
            log::info!("[glossary] {}: {} назван по разговору - {} ({})", meeting_id, s.label, s.name, s.why);
            count += 1;
        }
    }
    count
}

/// Словарь перед вычиткой и резюме: собрать и сохранить. Собеседников по разговору узнаёт резюме (оно читает встречу
/// целиком и внимательнее; в словаре на пробе 19.11 узнавание то было, то нет) - см. apply_speakers.
pub async fn prepare(pool: &SqlitePool, meeting_id: &str, settings: &AiSummarySettings) -> MeetingGlossary {
    let g = build(pool, meeting_id, settings).await;
    save(pool, meeting_id, &g).await;
    g
}

/// Кто из «Собеседников» кто - из блока, который резюме выводит после протокола:
/// <<<СОБЕСЕДНИКИ {"Собеседник 1": "Иван"} СОБЕСЕДНИКИ>>>. Возвращает протокол без блока и узнанных собеседников.
pub fn take_speakers(answer: &str) -> (String, Vec<SpeakerGuess>) {
    let Some(start) = answer.find("<<<СОБЕСЕДНИКИ") else {
        return (answer.to_string(), Vec::new());
    };
    let body_from = start + "<<<СОБЕСЕДНИКИ".len();
    let (body, rest) = match answer[body_from..].find("СОБЕСЕДНИКИ>>>") {
        Some(e) => (&answer[body_from..body_from + e], &answer[body_from + e + "СОБЕСЕДНИКИ>>>".len()..]),
        None => (&answer[body_from..], ""),
    };
    let protocol = format!("{}{}", answer[..start].trim_end(), rest.trim_end()).trim().to_string();
    let speakers = match (body.find('{'), body.rfind('}')) {
        (Some(a), Some(b)) if b > a => serde_json::from_str::<std::collections::BTreeMap<String, String>>(&body[a..=b])
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(label, name)| {
                clean_speaker(SpeakerGuess { label, name, why: "по разговору (резюме)".to_string() })
            })
            .collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    // Одно имя двум собеседникам - неясно, кто есть кто: никому.
    let names: Vec<String> = speakers.iter().map(|s| s.name.to_lowercase()).collect();
    let speakers =
        speakers.into_iter().filter(|s| names.iter().filter(|n| **n == s.name.to_lowercase()).count() == 1).collect();
    (protocol, speakers)
}

/// Заменить искажения правильным написанием как есть (без падежей) - когда модель недоступна или реплику не исправила,
/// а пользователь сам попросил «Исправить везде».
pub fn replace_variants(text: &str, g: &MeetingGlossary) -> String {
    let mut out = text.to_string();
    for t in &g.terms {
        if let Some(re) = variants_regex(&t.wrong) {
            out = re.replace_all(&out, regex::NoExpand(&t.right)).into_owned();
        }
    }
    out
}

/// Итог «Исправить везде».
#[derive(Debug, Clone, Default, Serialize)]
pub struct FixTermResult {
    /// Реплик, где нашлось слово.
    pub found: usize,
    /// Реплик исправлено.
    pub fixed: usize,
    /// Исправлено ли резюме.
    pub summary_fixed: bool,
}

/// «Исправить везде» (19.11.2026): слово, которое пользователь нашёл поиском по расшифровке, исправляется во всех
/// репликах (показываемый текст - transcripts.polished; исходник «как распознано» не трогаем) и в резюме, с падежами -
/// моделью, без модели - заменой как есть. Пара запоминается: следующие встречи получат её в словаре.
/// Раньше это делала отдельная сессия Claude руками: оба поля реплик, резюме, файл записи, переотправка.
pub async fn fix_term(pool: &SqlitePool, meeting_id: &str, wrong: &str, right: &str) -> Result<FixTermResult, String> {
    let (wrong, right) = (wrong.trim(), right.trim());
    if wrong.is_empty() || right.is_empty() {
        return Err("Впишите, что исправить и как правильно".to_string());
    }
    if wrong.chars().count() > MAX_LEN || right.chars().count() > MAX_LEN {
        return Err("Слишком длинно - исправляется слово или имя".to_string());
    }
    if wrong == right {
        return Err("Написано так же".to_string());
    }
    let settings = crate::pty_terminal_commands::load_ai_settings(pool).await;
    // Искажения: то, что нашёл пользователь, и другие искажения того же имени из словаря встречи и прошлых правок.
    let forms = declensions(right);
    let mut variants: Vec<String> = vec![wrong.to_string()];
    let same = |t: &Term| t.right.trim().to_lowercase() == right.to_lowercase();
    let known: Vec<String> = load(pool, meeting_id)
        .await
        .map(|g| g.terms)
        .unwrap_or_default()
        .into_iter()
        .chain(user_terms(pool).await)
        .filter(|t| same(t))
        .flat_map(|t| t.wrong)
        .collect();
    for w in known {
        if !variants.iter().any(|v| v.to_lowercase() == w.to_lowercase()) && !forms.contains(&w.to_lowercase()) {
            variants.push(w);
        }
    }
    let g = MeetingGlossary { terms: vec![Term { right: right.to_string(), wrong: variants.clone() }], speakers: vec![] };
    let matcher = g.matcher();
    let m = transcript_polish::load_lines(pool, meeting_id, true).await?;
    let raw = transcript_polish::load_lines(pool, meeting_id, false).await?;
    let current: Vec<String> = m.lines.iter().map(|l| l.text.clone()).collect();
    let todo: Vec<usize> =
        m.lines.iter().filter(|l| !l.text.trim().is_empty() && matcher.has_wrong(&l.text)).map(|l| l.n).collect();
    let mut result = FixTermResult { found: todo.len(), ..Default::default() };

    if !todo.is_empty() {
        let attempts = if matches!(settings.provider.as_str(), "claude" | "codex") {
            transcript_polish::attempts_with_effort(&settings, "low")
        } else {
            Vec::new()
        };
        // Распознанный текст модели не показываем: здесь нужно только слово, а по распознанному она возвращала в
        // вычитанные реплики убранные паразиты (проба 19.11).
        let (more, _, _) = transcript_polish::fix_names_in_lines(
            &attempts,
            &m.title,
            &g,
            &m.lines,
            &current,
            &current,
            &todo,
            m.russian,
            true,
        )
        .await;
        let mut fixes: std::collections::HashMap<usize, String> = more;
        // Что модель не исправила - заменой как есть: пользователь сам сказал, что это искажение.
        for &n in &todo {
            let t = fixes.get(&n).cloned().unwrap_or_else(|| current[n - 1].clone());
            if matcher.has_wrong(&t) {
                fixes.insert(n, replace_variants(&t, &g));
            }
        }
        fixes.retain(|n, new| *new != current[*n - 1]);
        let mut tx = pool.begin().await.map_err(|e| e.to_string())?;
        for (n, new) in &fixes {
            // Совпало с исходником - вычитка этой реплики больше не нужна.
            let value: Option<&str> = if *new == raw.lines[n - 1].text { None } else { Some(new.as_str()) };
            sqlx::query("UPDATE transcripts SET polished = ? WHERE id = ?")
                .bind(value)
                .bind(&m.lines[n - 1].id)
                .execute(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;
        }
        tx.commit().await.map_err(|e| e.to_string())?;
        result.fixed = fixes.len();
    }

    // Резюме: то же слово с падежами - проходом сверки написания, что осталось - заменой как есть.
    let summary: Option<(String,)> = sqlx::query_as(
        "SELECT result FROM summary_processes WHERE meeting_id = ? AND status = 'completed' AND result IS NOT NULL
         AND result != '' ORDER BY updated_at DESC LIMIT 1",
    )
    .bind(meeting_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| e.to_string())?;
    if let Some((json,)) = summary {
        let markdown = serde_json::from_str::<serde_json::Value>(&json)
            .ok()
            .and_then(|v| v.get("markdown").and_then(|x| x.as_str()).map(|x| x.to_string()))
            .unwrap_or(json);
        if matcher.has_wrong(&markdown) {
            let mut fixed = if matches!(settings.provider.as_str(), "claude" | "codex") {
                crate::pty_terminal_commands::fix_summary_terms(&settings, &markdown, &g).await
            } else {
                markdown.clone()
            };
            if matcher.has_wrong(&fixed) {
                fixed = replace_variants(&fixed, &g);
            }
            if fixed != markdown {
                crate::pty_terminal_commands::store_summary_markdown(pool, meeting_id, &fixed).await?;
                result.summary_fixed = true;
            }
        }
    }
    remember_term(pool, right, &variants).await?;
    log::info!(
        "[fix-term] {}: «{}» -> «{}»: реплик найдено {}, исправлено {}, резюме {}",
        meeting_id, wrong, right, result.found, result.fixed, result.summary_fixed
    );
    Ok(result)
}

/// Кнопка «Исправить везде» в поиске по расшифровке. Открытый экран встречи перечитывает реплики и резюме по событиям;
/// расшифровка заново уходит на сервер (резюме уходит при сохранении).
#[tauri::command]
pub async fn meeting_fix_term<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    state: tauri::State<'_, crate::state::AppState>,
    meeting_id: String,
    wrong: String,
    right: String,
) -> Result<FixTermResult, String> {
    use tauri::Emitter;
    let pool = state.db_manager.pool().clone();
    let r = fix_term(&pool, &meeting_id, &wrong, &right).await?;
    if r.fixed > 0 {
        let _ = app.emit("transcript-polished", serde_json::json!({ "meeting_id": &meeting_id, "changed": r.fixed }));
        let (pool, mid) = (pool.clone(), meeting_id.clone());
        tauri::async_runtime::spawn(async move { crate::transcript_polish::upload_polished(&pool, &mid).await });
    }
    if r.summary_fixed {
        let _ = app.emit("ai-summary-saved", meeting_id.clone());
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "Я пообщался с Сергеем.\nСерге и не сказал ничего.\nДа, Серге сказал, что надо к Сергю сходить.\n\
                        Эксель и Иксель - одна программа.\nСергея не было.";

    #[test]
    fn keeps_only_variants_present_in_text_and_not_right_forms() {
        let raw = MeetingGlossary {
            terms: vec![
                Term {
                    right: "Сергей".into(),
                    wrong: vec!["Серге".into(), "к Сергю".into(), "Сергеем".into(), "Сергея".into(), "Серж".into(), "Серге".into()],
                },
                Term { right: "Excel".into(), wrong: vec!["Эксель".into(), "Иксель".into()] },
                Term { right: "Ничего".into(), wrong: vec!["нет такого".into()] },
            ],
            speakers: vec![],
        };
        let g = clean(raw, TEXT);
        assert_eq!(g.terms.len(), 2);
        assert_eq!(g.terms[0].wrong, vec!["Серге".to_string(), "к Сергю".to_string()]);
        assert_eq!(g.terms[1].wrong, vec!["Эксель".to_string(), "Иксель".to_string()]);
    }

    #[test]
    fn matcher_finds_whole_words_only() {
        let g = MeetingGlossary {
            terms: vec![Term { right: "Анатолий".into(), wrong: vec!["Анатоли".into(), "сана толем".into(), "Анат".into()] }],
            speakers: vec![],
        };
        let m = g.matcher();
        assert!(m.has_wrong("пообщались с Анатоли."));
        assert!(m.has_wrong("тогда сана  толем насчёт сроков"));
        assert!(m.has_wrong("Анат не придёт."));
        assert!(!m.has_wrong("вместе с Анатолием и Анатолию"));
        assert!(!m.has_wrong("анатомический атлас"));
        assert_eq!(m.found("с Анатоли и Анат"), vec![("Анатолий".to_string(), "Анатоли".to_string()), ("Анатолий".to_string(), "Анат".to_string())]);
    }

    #[test]
    fn variants_must_sound_alike() {
        // Проба 19.11: верные искажения.
        for w in ["Анатоли", "Анат", "сана толем", "Санатоли", "А Натоли", "к Натолю", "с Санатоли"] {
            assert!(sounds_alike(w, "Анатолий"), "{}", w);
        }
        assert!(sounds_alike("Yandex", "Яндекс"));
        assert!(sounds_alike("Яндыкс", "Яндекс"));
        assert!(sounds_alike("Сидарова", "Сидоров"));
        assert!(sounds_alike("Осага", "ОСАГО"));
        assert!(sounds_alike("Иксбокс", "Xbox"));
        assert!(sounds_alike("Эксель", "Excel"));
        // Догадки модели, после которых добор портил текст.
        assert!(!sounds_alike("Сидарова", "Михаил"));
        assert!(!sounds_alike("Гольше", "Анатолий"));
        assert!(!sounds_alike("Угор", "Ира"));
        assert!(!sounds_alike("Юлий", "Ира"));
        assert!(!sounds_alike("Omega Mobile", "Омега-банк"));
        assert!(!sounds_alike("ЕС", "ЕСИМ"));
        assert!(!sounds_alike("Иишкой", "ИИ"));
        // Общее имя не делает разных людей одним (проба 19.11).
        assert!(!sounds_alike("Иван Сидоров", "Иван Смирнов"));
        assert!(!sounds_alike("Иван", "Иван Петров"));
        assert!(sounds_alike("Иван Сидаров", "Иван Сидоров"));
        assert!(sounds_alike("добра связь", "Добросвязь"));
    }

    #[test]
    fn right_form_inside_text_is_not_a_distortion() {
        let g = MeetingGlossary {
            terms: vec![Term { right: "сравни.ру".into(), wrong: vec!["сравни".into()] }],
            speakers: vec![],
        };
        let m = g.matcher();
        assert!(!m.has_wrong("партнёров (в т.ч. сравни.ру) до февраля"));
        assert!(m.has_wrong("тогда он сравни, посмотрит"));
    }

    #[test]
    fn speakers_block_is_cut_from_protocol() {
        let a = "🗓 Встреча\n- пункт\n\n<<<СОБЕСЕДНИКИ {\"Собеседник 1\": \"Иван\", \"Собеседник 3\": \"не знаю\"} СОБЕСЕДНИКИ>>>\n";
        let (p, sp) = take_speakers(a);
        assert_eq!(p, "🗓 Встреча\n- пункт");
        assert_eq!(sp.len(), 1);
        assert_eq!((sp[0].label.as_str(), sp[0].name.as_str()), ("Собеседник 1", "Иван"));
        // Без закрывающей метки - блок до конца всё равно убирается.
        let (p, sp) = take_speakers("Протокол\n<<<СОБЕСЕДНИКИ {}");
        assert_eq!(p, "Протокол");
        assert!(sp.is_empty());
        // Без блока - как есть.
        assert_eq!(take_speakers("Протокол").0, "Протокол");
    }

    #[test]
    fn restored_name_is_seen() {
        let g = MeetingGlossary {
            terms: vec![Term { right: "Сергей".into(), wrong: vec!["Серг и не".into()] }],
            speakers: vec![SpeakerGuess { label: "Собеседник 1".into(), name: "Иван".into(), why: "x".into() }],
        };
        assert!(g.restored("Серг и не сказал.", "Сергей не сказал."));
        assert!(!g.restored("Сергей сказал.", "Сергей сказал."));
        assert!(!g.restored("с Сергеем говорили", "С Сергеем говорили."));
        assert_eq!(g.speaker_lines(), "Собеседник 1 - это Иван");
    }

    #[test]
    fn declensions_of_names() {
        assert!(declensions("Анатолий").contains(&"анатолием".to_string()));
        assert!(!declensions("Анатолий").contains(&"анатоли".to_string()));
        assert!(declensions("Иван").contains(&"иваном".to_string()));
        assert!(declensions("Вера").contains(&"верой".to_string()));
        assert_eq!(declensions("Excel"), vec!["excel".to_string()]);
    }

    #[test]
    fn parses_answer_in_fence_and_checks_speakers() {
        let a = "Вот:\n<<<СЛОВАРЬ\n```json\n{\"terms\": [{\"right\": \"Сергей\", \"wrong\": [\"Серге\"]}], \
                 \"speakers\": [{\"label\": \"Собеседник 1\", \"name\": \"Иван\", \"why\": \"12:30 Вы: «Иван, когда созвонимся?»\"}, \
                 {\"label\": \"Вы\", \"name\": \"Михаил\", \"why\": \"x\"}, \
                 {\"label\": \"Собеседник 2\", \"name\": \"иван петров из банка\", \"why\": \"x\"}, \
                 {\"label\": \"Собеседник 3\", \"name\": \"Олег\", \"why\": \"\"}]}\n```\nСЛОВАРЬ>>>";
        let g = parse_answer(a, TEXT);
        assert_eq!(g.terms, vec![Term { right: "Сергей".into(), wrong: vec!["Серге".into()] }]);
        assert_eq!(g.speakers.len(), 1);
        assert_eq!(g.speakers[0].label, "Собеседник 1");
        assert_eq!(g.speakers[0].name, "Иван");
        assert!(parse_answer("без меток {\"terms\": []}", TEXT).is_empty());
    }

    #[test]
    fn same_name_for_two_speakers_is_dropped() {
        let raw = MeetingGlossary {
            terms: vec![],
            speakers: vec![
                SpeakerGuess { label: "Собеседник 1".into(), name: "Иван".into(), why: "a".into() },
                SpeakerGuess { label: "Собеседник 2".into(), name: "Иван".into(), why: "b".into() },
                SpeakerGuess { label: "Собеседник 3".into(), name: "Олег".into(), why: "c".into() },
            ],
        };
        let g = clean(raw, TEXT);
        assert_eq!(g.speakers.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), vec!["Олег"]);
    }

    #[test]
    fn replace_as_is_keeps_right_forms() {
        let g = MeetingGlossary {
            terms: vec![Term { right: "Анатолий".into(), wrong: vec!["Анатоли".into(), "Санатоли".into()] }],
            speakers: vec![],
        };
        assert_eq!(replace_variants("с Анатоли и Санатоли, а с Анатолием всё ясно", &g), "с Анатолий и Анатолий, а с Анатолием всё ясно");
    }

    #[test]
    fn user_terms_join_only_when_present() {
        let mut g = MeetingGlossary::default();
        g.merge_user_terms(
            &[
                Term { right: "Excel".into(), wrong: vec!["Иксель".into(), "Эксель".into()] },
                Term { right: "Jira".into(), wrong: vec!["Джира".into()] },
            ],
            TEXT,
        );
        assert_eq!(g.terms, vec![Term { right: "Excel".into(), wrong: vec!["Иксель".into(), "Эксель".into()] }]);
    }
}
