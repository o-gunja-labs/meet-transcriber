//! Обратная транслитерация латинских терминов из `hotwords.txt` после GigaAM:
//! «апи» → «API», «джира» → «Jira», «гитлаб» → «GitLab».
//!
//! Заменяет только целые слова (с нормализацией `ё` → `е` при сравнении) и защищает
//! короткие/частые русские слова («мира», «порт», «кот», «код» и их падежные формы).

use crate::asr::RawSegment;
use std::collections::HashSet;

const DIGRAPHS: &[(&str, &str)] = &[
    ("sch", "ш"),
    ("sh", "ш"),
    ("ch", "ч"),
    ("zh", "ж"),
    ("kh", "х"),
    ("ph", "ф"),
    ("th", "т"),
    ("ts", "ц"),
    ("ck", "к"),
    ("qu", "кв"),
    ("ya", "я"),
    ("yu", "ю"),
    ("yo", "е"),
    ("ee", "и"),
    ("oo", "у"),
];

const COMMON_RU_LIST: &str = "
а и в во не что он на я с со как то все она так его но да ты к у же вы за бы по
только ее мне было вот от меня еще нет о из ему теперь когда даже ну вдруг ли
если уже или ни быть был него до вас нибудь опять уж вам ведь там потом себя
ничего ей может они тут где есть надо ней для мы тебя их чем была сам чтоб без
будто чего раз тоже себе под будет ж тогда кто этот того потому этого какой
совсем ним здесь этом один почти мой тем чтобы нее сейчас были куда зачем всех
никогда можно при наконец два об другой хоть после над больше тот через эти нас
про всего них какая много разве три эту моя впрочем хорошо свою этой перед иногда
лучше чуть том нельзя такой им более всегда конечно всю между дом мир кот кит нос
сон рот бар бит пол мол лук сок сом сыр мак мяч мат мэр лес лев лис лад лак лом
мост порт пост сет сайт тест тон тор ток топ тир тип вес вид вода дым дар дуб
жук зал зуб зона игра каса касса код кол кон кран крот кум лама лапа липа лот
макс мира док нда лан сап скала редис консул ага угу эх ох ах ой
вася петя саша маша даша миша лена катя оля аня таня коля толя дима
";

const ENDINGS: &[&str] = &[
    "ами", "ями", "ом", "ем", "ой", "ей", "ов", "ев", "ам", "ям", "ах", "ях", "а", "я", "у", "ю",
    "е", "ы", "и", "ь",
];
const BASE_ENDINGS: &[&str] = &["", "а", "я", "ь", "о", "й"];

const MAX_VARIANTS: usize = 8;

#[derive(Debug, Clone)]
pub struct TranslitRule {
    pub from_tokens: Vec<String>,
    pub to: String,
}

fn letter_cyr(ch: char) -> Option<&'static str> {
    Some(match ch {
        'a' => "а",
        'b' => "б",
        'c' => "к",
        'd' => "д",
        'e' => "е",
        'f' => "ф",
        'g' => "г",
        'h' => "х",
        'i' => "и",
        'j' => "й",
        'k' => "к",
        'l' => "л",
        'm' => "м",
        'n' => "н",
        'o' => "о",
        'p' => "п",
        'q' => "к",
        'r' => "р",
        's' => "с",
        't' => "т",
        'u' => "у",
        'v' => "в",
        'w' => "в",
        'x' => "кс",
        'y' => "и",
        'z' => "з",
        _ => return None,
    })
}

fn spelled_cyr(ch: char) -> Option<&'static str> {
    Some(match ch {
        'a' => "эй",
        'b' => "би",
        'c' => "си",
        'd' => "ди",
        'e' => "и",
        'f' => "эф",
        'g' => "джи",
        'h' => "эйч",
        'i' => "ай",
        'j' => "джей",
        'k' => "кей",
        'l' => "эл",
        'm' => "эм",
        'n' => "эн",
        'o' => "оу",
        'p' => "пи",
        'q' => "кью",
        'r' => "ар",
        's' => "эс",
        't' => "ти",
        'u' => "ю",
        'v' => "ви",
        'w' => "дабл ю",
        'x' => "икс",
        'y' => "уай",
        'z' => "зед",
        _ => return None,
    })
}

fn fold_ru(s: &str) -> String {
    s.to_lowercase().replace('ё', "е")
}

fn common_set() -> HashSet<&'static str> {
    COMMON_RU_LIST.split_whitespace().collect()
}

fn is_common_ru(token: &str, common: &HashSet<&str>) -> bool {
    let t = fold_ru(token);
    if common.contains(t.as_str()) {
        return true;
    }
    for end in ENDINGS {
        if let Some(stem) = t.strip_suffix(end) {
            if stem.chars().count() >= 2 {
                for base in BASE_ENDINGS {
                    let cand = format!("{stem}{base}");
                    if common.contains(cand.as_str()) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn has_latin(s: &str) -> bool {
    s.chars().any(|c| c.is_ascii_alphabetic())
}

fn is_acronym(word: &str) -> bool {
    let n = word.chars().count();
    (2..=5).contains(&n) && word.chars().all(|c| c.is_ascii_uppercase())
}

fn read_latin(word: &str, english: bool) -> String {
    let lower = word.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &lower[i..];
        if let Some(&(lat, cyr)) = DIGRAPHS.iter().find(|&&(lat, _)| rest.starts_with(lat)) {
            out.push_str(cyr);
            i += lat.len();
            continue;
        }
        let ch = bytes[i] as char;
        let nxt = bytes.get(i + 1).map(|&b| b as char);
        if english && ch == 'j' {
            out.push_str("дж");
        } else if english && ch == 'c' && matches!(nxt, Some('e' | 'i' | 'y')) {
            out.push('с');
        } else if english && ch == 'y' && nxt.is_none() {
            out.push('и');
        } else if let Some(cyr) = letter_cyr(ch) {
            out.push_str(cyr);
        } else {
            out.push(ch);
        }
        i += 1;
    }
    out
}

fn word_variants(word: &str) -> Vec<String> {
    if !has_latin(word) {
        return vec![fold_ru(word)];
    }
    let mut found = vec![read_latin(word, false), read_latin(word, true)];
    if is_acronym(word) {
        let spelled: Vec<&str> = word
            .to_ascii_lowercase()
            .chars()
            .filter_map(spelled_cyr)
            .collect();
        if !spelled.is_empty() {
            found.push(spelled.join(" "));
        }
    }
    let mut dedup = Vec::new();
    for v in found {
        let folded = fold_ru(&v);
        if !folded.is_empty() && !dedup.contains(&folded) {
            dedup.push(folded);
        }
    }
    dedup
}

fn split_alpha_runs(term: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut cur_latin: Option<bool> = None;
    for ch in term.chars() {
        if ch.is_ascii_alphabetic() {
            if cur_latin == Some(false) && !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            cur.push(ch);
            cur_latin = Some(true);
        } else if ch.is_alphabetic() {
            if cur_latin == Some(true) && !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            cur.push(ch);
            cur_latin = Some(false);
        } else if !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
            cur_latin = None;
        }
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

/// Извлечь термины из текста `hotwords.txt` (отбрасывая `#`-комментарии и веса `:2.0`).
pub fn parse_hotwords_terms(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let clean = line.split('#').next().unwrap_or("").trim();
        if clean.is_empty() {
            continue;
        }
        // Поддерживаем и по строке на термин, и через запятую
        for part in clean.split(',') {
            let mut tokens: Vec<&str> = part.split_whitespace().collect();
            if tokens.len() > 1
                && tokens
                    .last()
                    .is_some_and(|t| t.starts_with(':') && t[1..].parse::<f32>().is_ok())
            {
                tokens.pop();
            }
            let term = tokens.join(" ");
            if !term.is_empty() && !out.contains(&term) {
                out.push(term);
            }
        }
    }
    out
}

/// Построить правила обратной транслитерации для списка терминов из `hotwords.txt`.
pub fn build_translit_rules(hotwords_raw: &str) -> Vec<TranslitRule> {
    let common = common_set();
    let terms = parse_hotwords_terms(hotwords_raw);
    let mut rules = Vec::new();
    let mut seen: HashSet<Vec<String>> = HashSet::new();

    for term in terms {
        if !has_latin(&term) || term.chars().any(|c| c.is_ascii_digit()) {
            continue;
        }
        let words = split_alpha_runs(&term);
        if words.is_empty() {
            continue;
        }
        let per_word: Vec<Vec<String>> = words.iter().map(|w| word_variants(w)).collect();
        let mut combos: Vec<Vec<String>> = vec![Vec::new()];
        for variants in &per_word {
            let mut next = Vec::new();
            for base in &combos {
                for v in variants {
                    if next.len() >= MAX_VARIANTS {
                        break;
                    }
                    let mut c = base.clone();
                    c.extend(v.split_whitespace().map(String::from));
                    next.push(c);
                }
                if next.len() >= MAX_VARIANTS {
                    break;
                }
            }
            combos = next;
        }

        for tokens in combos {
            let letters: usize = tokens.iter().map(|t| t.chars().count()).sum();
            if letters < 3 {
                continue;
            }
            if tokens.len() == 1 && is_common_ru(&tokens[0], &common) {
                continue;
            }
            if tokens.iter().all(|t| is_common_ru(t, &common)) {
                continue;
            }
            if seen.insert(tokens.clone()) {
                rules.push(TranslitRule {
                    from_tokens: tokens,
                    to: term.clone(),
                });
            }
        }
    }

    // Более длинные фразы применяем раньше коротких
    rules.sort_by_key(|a| std::cmp::Reverse(a.from_tokens.len()));
    rules
}

/// Применить правила обратной транслитерации к строке (целыми словами, сохраняя пунктуацию).
pub fn apply_rules_to_text(text: &str, rules: &[TranslitRule]) -> (String, usize) {
    if rules.is_empty() || text.is_empty() {
        return (text.to_string(), 0);
    }
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() {
        return (text.to_string(), 0);
    }

    let stripped: Vec<(&str, String, &str)> = words
        .iter()
        .map(|w| split_word_punct(w))
        .collect();

    let mut out = Vec::with_capacity(words.len());
    let mut i = 0;
    let mut replacements = 0usize;

    while i < stripped.len() {
        let mut matched = false;
        for rule in rules {
            let n = rule.from_tokens.len();
            if i + n > stripped.len() {
                continue;
            }
            // Внутри многословной фразы между словами не должно быть знаков препинания
            let mut ok = true;
            for k in 0..n {
                if stripped[i + k].1 != rule.from_tokens[k] {
                    ok = false;
                    break;
                }
                if k + 1 < n && (!stripped[i + k].2.is_empty() || !stripped[i + k + 1].0.is_empty())
                {
                    ok = false;
                    break;
                }
            }
            if ok {
                let lead = stripped[i].0;
                let trail = stripped[i + n - 1].2;
                out.push(format!("{lead}{}{trail}", rule.to));
                i += n;
                replacements += 1;
                matched = true;
                break;
            }
        }
        if !matched {
            out.push(words[i].to_string());
            i += 1;
        }
    }

    (out.join(" "), replacements)
}

fn split_word_punct(word: &str) -> (&str, String, &str) {
    let bytes = word.as_bytes();
    let mut start = 0;
    for (idx, ch) in word.char_indices() {
        if ch.is_alphanumeric() {
            start = idx;
            break;
        }
        start = idx + ch.len_utf8();
    }
    let mut end = bytes.len();
    for (idx, ch) in word.char_indices().rev() {
        if ch.is_alphanumeric() {
            end = idx + ch.len_utf8();
            break;
        }
        end = idx;
    }
    if start >= end {
        return (word, String::new(), "");
    }
    (&word[..start], fold_ru(&word[start..end]), &word[end..])
}

/// Применить обратную транслитерацию к списку `RawSegment` на месте.
pub fn apply_hotwords_translit(segs: &mut [RawSegment], hotwords_raw: &str) -> usize {
    let rules = build_translit_rules(hotwords_raw);
    if rules.is_empty() {
        return 0;
    }
    let mut total = 0usize;
    for seg in segs {
        let (new_text, n) = apply_rules_to_text(&seg.text, &rules);
        if n > 0 {
            seg.text = new_text;
            total += n;
            // Обновляем одиночные совпадения и в пословных таймкодах
            for w in &mut seg.words {
                let (wt, wn) = apply_rules_to_text(w.text.trim(), &rules);
                if wn > 0 {
                    w.text = format!(" {wt}");
                }
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_latin_terms_and_protects_common_russian_words() {
        let rules = build_translit_rules("API\nJira\nGitLab\nMira\nPort\nSmart Monitor\n");
        let (res, n) = apply_rules_to_text(
            "Подняли апи, завели задачу в джира и запушили в гитлаб, а мира и порт не трогаем.",
            &rules,
        );
        assert_eq!(n, 3);
        assert_eq!(
            res,
            "Подняли API, завели задачу в Jira и запушили в GitLab, а мира и порт не трогаем."
        );
    }

    #[test]
    fn restores_spelled_acronym_and_multiword_term() {
        let rules = build_translit_rules("API\nSmart Monitor\n");
        let (res, n) = apply_rules_to_text("Сделали эй пи ай для смарт монитор.", &rules);
        assert_eq!(n, 2);
        assert_eq!(res, "Сделали API для Smart Monitor.");
    }
}
