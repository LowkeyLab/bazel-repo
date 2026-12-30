use std::collections::HashMap;

/// Returns whether the converter treats this character as Hanzi.
#[must_use]
pub const fn is_hanzi(c: char) -> bool {
    matches!(c,'㐀'..='䶿'|'一'..='鿿'|'〇'|'𠀀'..='𲎯')
}

fn marked(raw: &str) -> Option<String> {
    if raw == "xx5" {
        return None;
    }
    let tone = raw.chars().last()?.to_digit(10)?;
    let mut word = raw[..raw.len() - 1].to_lowercase().replace("u:", "ü");
    // A contracted entry such as 兙 [shi2ke4] has no single aligned syllable.
    if word.bytes().any(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if tone == 5 {
        return Some(word);
    }
    let index = word
        .find('a')
        .or_else(|| word.find('e'))
        .or_else(|| word.find("ou"))
        .or_else(|| word.rfind(['i', 'o', 'u', 'ü']))
        .or_else(|| word.find(['m', 'n']))?;
    let vowel = word[index..].chars().next()?;
    let marks = match vowel {
        'a' => "āáǎà",
        'e' => "ēéěè",
        'i' => "īíǐì",
        'o' => "ōóǒò",
        'u' => "ūúǔù",
        'ü' => "ǖǘǚǜ",
        'n' => "nńňǹ",
        'm' => "mḿmm",
        _ => return None,
    };
    let mark = marks.chars().nth(tone.checked_sub(1)? as usize)?;
    if mark == vowel {
        word.insert(
            index + 1,
            ['\u{304}', '\u{301}', '\u{30c}', '\u{300}'][tone as usize - 1],
        );
    } else {
        word.replace_range(index..index + vowel.len_utf8(), &mark.to_string());
    }
    Some(word)
}

const RESULT_LIMIT: usize = 5;

#[derive(PartialEq)]
struct Entry {
    units: Vec<String>,
    score: f64,
}

impl Entry {
    fn respects_locks(&self, start: usize, locks: &HashMap<usize, String>) -> bool {
        locks.is_empty()
            || self.units.iter().enumerate().all(|(offset, value)| {
                locks
                    .get(&(start + offset))
                    .is_none_or(|lock| lock == value)
            })
    }

    fn context_score(&self, start: usize, evidence: &[Votes]) -> f64 {
        self.units
            .iter()
            .enumerate()
            .filter_map(|(offset, reading)| evidence.get(start + offset)?.get(reading))
            .sum()
    }
}

type Index = HashMap<String, Vec<Entry>>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum IndexMode {
    Readings,
    Both,
}

pub struct Dictionary {
    mode: IndexMode,
    model: Option<Model>,
    pair_counts: HashMap<(char, char), f64>,
    hanzi: Index,
    words: Index,
    log_unit_probability: f64,
    longest: usize,
}

impl Dictionary {
    #[must_use]
    pub fn new(cedict: &str, counts: &str) -> Self {
        Self::load(cedict, counts, IndexMode::Both)
    }

    /// Load the reading index without building the pinyin-to-Hanzi index.
    #[must_use]
    pub fn reader(cedict: &str, counts: &str) -> Self {
        Self::load(cedict, counts, IndexMode::Readings)
    }

    fn load(cedict: &str, counts: &str, mode: IndexMode) -> Self {
        let mut total = 0.0_f64;
        let mut frequencies = HashMap::new();

        for line in counts.lines() {
            let mut fields = line.split_whitespace();
            if let (Some(word), Some(count)) = (
                fields.next(),
                fields.next().and_then(|v| v.parse::<f64>().ok()),
            ) {
                total += count;

                frequencies.insert(word, count);
            }
        }
        let log_unit_probability = -total.max(1.0).ln();
        let mut words = Index::new();
        let mut hanzi = Index::new();
        let mut longest = 0;
        for line in cedict.lines().filter(|line| !line.starts_with('#')) {
            let Some((heads, rest)) = line.split_once(" [") else {
                continue;
            };
            let Some((_, word)) = heads.split_once(' ') else {
                continue;
            };
            if !word.chars().all(is_hanzi) {
                continue;
            }
            let Some((reading, _)) = rest.split_once(']') else {
                continue;
            };
            let Some(syllables) = reading
                .split_whitespace()
                .map(marked)
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            if syllables.len() == word.chars().count() {
                longest = longest.max(syllables.len());
                let score =
                    frequencies.get(word).copied().unwrap_or(1.0).ln() + log_unit_probability;
                if mode == IndexMode::Both {
                    // Reverse lookup walks backward from each phrase ending.
                    let key = reading
                        .split_whitespace()
                        .rev()
                        .map(|raw| raw[..raw.len() - 1].to_lowercase().replace("u:", "ü"))
                        .collect::<Vec<_>>()
                        .join(" ");

                    hanzi.entry(key).or_default().push(Entry {
                        units: word.chars().map(|c| c.to_string()).collect(),
                        score,
                    });
                }
                words
                    .entry(word.chars().rev().collect())
                    .or_default()
                    .push(Entry {
                        units: syllables,
                        score,
                    });
            }
        }
        for matches in hanzi.values_mut().chain(words.values_mut()) {
            matches.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.units.cmp(&b.units)));
            matches.dedup();
        }
        Self {
            mode,
            model: None,
            pair_counts: HashMap::new(),
            hanzi,
            words,
            log_unit_probability,
            longest,
        }
    }

    #[must_use]
    pub fn readings(&self) -> std::collections::BTreeMap<char, std::collections::BTreeSet<&str>> {
        let mut options = std::collections::BTreeMap::new();
        for (key, entries) in &self.words {
            for entry in entries {
                for (character, reading) in key.chars().rev().zip(&entry.units) {
                    options
                        .entry(character)
                        .or_insert_with(std::collections::BTreeSet::new)
                        .insert(reading.as_str());
                }
            }
        }
        options
    }

    /// Preserve the result complement in words such as 睡着 when the
    /// encoder predicts the neutral aspect particle. Require a unique
    /// dictionary reading and agreement on the rest of the word.
    pub fn restore_resultatives(&self, text: &str, values: &mut [String]) {
        if !text.contains('着') {
            return;
        }
        let chars = text.chars().collect::<Vec<_>>();
        if chars.len() != values.len() {
            return;
        }
        for (i, &c) in chars.iter().enumerate() {
            if c != '着' || values[i] != "zhe" {
                continue;
            }
            let mut key = String::from("着");
            for j in ((i + 1).saturating_sub(self.longest)..i).rev() {
                if !is_hanzi(chars[j]) {
                    break;
                }
                key.push(chars[j]);
                if let Some([entry]) = self.words.get(&key).map(Vec::as_slice)
                    && entry.units.last().is_some_and(|s| s == "zháo")
                    && entry.units[..i - j] == values[j..i]
                {
                    values[i] = String::from("zháo");
                    break;
                }
            }
        }
    }

    #[must_use]
    pub fn reverse(&self, text: &str) -> Vec<String> {
        self.reverse_with_limit::<RESULT_LIMIT>(text)
    }

    #[must_use]
    pub fn reverse_candidates(&self, text: &str) -> Vec<String> {
        self.reverse_with_limit::<16>(text)
    }

    fn reverse_with_limit<const LIMIT: usize>(&self, text: &str) -> Vec<String> {
        let tokens = tokenize(text, true);
        self.rank::<LIMIT>(
            &tokens,
            true,
            &HashMap::new(),
            0..tokens.len(),
            self.model.as_ref(),
        )
        .into_iter()
        .map(|row| {
            row.into_iter()
                .flat_map(|unit| [unit.value, unit.gap])
                .collect()
        })
        .collect()
    }

    #[must_use]
    pub fn convert<'a>(&'a self, text: &'a str) -> Vec<&'a str> {
        self.rank::<RESULT_LIMIT>(
            &tokenize(text, false),
            false,
            &HashMap::new(),
            0..0,
            self.model.as_ref(),
        )
        .remove(0)
        .into_iter()
        .map(|unit| unit.value)
        .collect()
    }

    #[must_use]
    pub fn correct<'a>(
        &'a self,
        text: &'a str,
        reverse: bool,
        locks: &HashMap<usize, String>,
        selection: std::ops::Range<usize>,
    ) -> Vec<Vec<Unit<'a>>> {
        self.correct_using(text, reverse, locks, selection, self.model.as_ref())
    }

    #[must_use]
    pub fn dictionary_only<'a>(
        &'a self,
        text: &'a str,
        reverse: bool,
        locks: &HashMap<usize, String>,
        selection: std::ops::Range<usize>,
    ) -> Vec<Vec<Unit<'a>>> {
        self.correct_using(text, reverse, locks, selection, None)
    }

    fn correct_using<'a>(
        &'a self,
        text: &'a str,
        reverse: bool,
        locks: &HashMap<usize, String>,
        selection: std::ops::Range<usize>,
        model: Option<&'a Model>,
    ) -> Vec<Vec<Unit<'a>>> {
        let tokens = tokenize(text, reverse);
        if selection.start > selection.end
            || selection.end > tokens.len()
            || locks.keys().any(|i| *i >= tokens.len())
        {
            return Vec::new();
        }
        self.rank::<RESULT_LIMIT>(&tokens, reverse, locks, selection, model)
    }

    fn unknown_reading<'a>(
        &'a self,
        source: &str,
        model: Option<&'a Model>,
        chars: &[char],
        index: usize,
        lock: Option<&String>,
    ) -> Option<&'a String> {
        let c = source.chars().next().filter(|&c| is_hanzi(c))?;
        if let Some(value) = lock {
            let trained = self.model.as_ref()?;
            // A reading can occur only in a phrase. It is still a valid
            // individual choice when the user locks a model prediction.
            if let Some(readings) = trained.allowed.get(&c) {
                return readings.get(value);
            }
            return trained
                .inventory
                .get_key_value(value)
                .map(|(reading, _)| reading);
        }
        if self.words.contains_key(source) {
            return None;
        }
        model?.predict(chars, index)
    }

    fn rank<'a, const LIMIT: usize>(
        &'a self,
        tokens: &[(&'a str, &'a str)],
        reverse: bool,
        locks: &HashMap<usize, String>,
        selection: std::ops::Range<usize>,
        model: Option<&'a Model>,
    ) -> Vec<Vec<Unit<'a>>> {
        let (chars, evidence) = match model {
            Some(m) if reverse => (Vec::new(), m.reverse.score(tokens)),
            Some(m) => m.score_tokens(tokens),
            None => Default::default(),
        };
        self.search::<LIMIT>(
            tokens,
            reverse,
            locks,
            selection,
            model,
            (&chars, &evidence),
        )
    }

    /// Replace one contiguous span of an aligned candidate. A copied token
    /// or punctuation boundary ends the current dictionary lookup.
    #[must_use]
    pub fn substitutions(&self, text: &str, seed: &str) -> Vec<String> {
        let paths = self.dictionary_only(text, true, &HashMap::new(), 0..0);
        let Some(units) = paths.first() else {
            return Vec::new();
        };
        let offsets = seed
            .char_indices()
            .map(|(i, _)| i)
            .chain([seed.len()])
            .collect::<Vec<_>>();
        let mut result = Vec::new();
        let mut pos = 0;
        for (i, unit) in units.iter().enumerate() {
            let start = pos;
            pos += unit.value.chars().count() + unit.gap.chars().count();
            let mut key = String::new();
            for (j, next) in units[i..].iter().take(self.longest).enumerate() {
                if !next.value.starts_with(is_hanzi) || (j > 0 && !units[i + j - 1].gap.is_empty())
                {
                    break;
                }
                if j > 0 {
                    key.insert(0, ' ');
                }
                key.insert_str(0, next.source);
                let Some(entries) = self.hanzi.get(&key) else {
                    continue;
                };
                let Some(&end) = offsets.get(start + j + 1) else {
                    break;
                };
                for entry in entries.iter().take(4) {
                    let mut candidate = seed.to_owned();
                    candidate.replace_range(offsets[start]..end, &entry.units.concat());
                    if candidate != seed && !result.contains(&candidate) {
                        result.push(candidate);
                    }
                }
            }
        }
        result
    }

    pub fn index_pairs(&mut self, counts: &str) {
        self.pair_counts.clear();
        for line in counts.lines() {
            let mut fields = line.split_whitespace();
            if let (Some(word), Some(count)) = (
                fields.next(),
                fields.next().and_then(|s| s.parse::<f64>().ok()),
            ) {
                for pair in word.chars().zip(word.chars().skip(1)) {
                    *self.pair_counts.entry(pair).or_default() += count;
                }
            }
        }
    }

    #[must_use]
    pub fn pair_support(&self, left: char, right: char) -> f64 {
        self.pair_counts
            .get(&(left, right))
            .copied()
            .unwrap_or_default()
            .ln_1p()
    }

    /// Look up words by their syllables in reverse order, as used by the reverse index.
    pub fn phrases(&self, reversed: &str) -> impl Iterator<Item = String> {
        self.hanzi
            .get(reversed)
            .into_iter()
            .flatten()
            .map(|entry| entry.units.concat())
    }

    pub fn homophones(&self, syllable: &str) -> impl Iterator<Item = &str> {
        self.hanzi
            .get(syllable)
            .into_iter()
            .flatten()
            .map(|entry| entry.units[0].as_str())
    }

    #[must_use]
    pub fn context_candidates(&self, text: &str, evidence: &[HashMap<String, f64>]) -> Vec<String> {
        let tokens = tokenize(text, true);
        self.search::<16>(
            &tokens,
            true,
            &HashMap::new(),
            0..tokens.len(),
            None,
            (&[], evidence),
        )
        .into_iter()
        .map(|row| {
            row.into_iter()
                .flat_map(|unit| [unit.value, unit.gap])
                .collect()
        })
        .collect()
    }

    fn search<'a, const LIMIT: usize>(
        &'a self,
        tokens: &[(&'a str, &'a str)],
        reverse: bool,
        locks: &HashMap<usize, String>,
        selection: std::ops::Range<usize>,
        model: Option<&'a Model>,
        (chars, evidence): (&[char], &[Votes]),
    ) -> Vec<Vec<Unit<'a>>> {
        let dictionary = if reverse { &self.hanzi } else { &self.words };
        let mut paths: Vec<Vec<Sentence>> = (0..=tokens.len()).map(|_| Vec::new()).collect();
        paths[tokens.len()].push(Sentence::default());
        let mut pending = Vec::new();
        for index in (0..tokens.len()).rev() {
            let (_, gap) = tokens[index];
            let mut key = String::new();
            for start in (0..=index).rev().take(self.longest) {
                if reverse && start != index {
                    if !separator(tokens[start].1) {
                        break;
                    }
                    key.push(' ');
                }
                key.push_str(tokens[start].0);
                let Some(matches) = dictionary.get(&key) else {
                    continue;
                };
                // Only candidates that differ within the selection need separate slots.
                let limit =
                    if start >= selection.end || index < selection.start || selection.is_empty() {
                        1
                    } else if selection.start <= start && index < selection.end {
                        LIMIT
                    } else {
                        matches.len()
                    };
                for entry in matches
                    .iter()
                    .filter(|entry| entry.respects_locks(start, locks))
                    .take(if evidence.is_empty() {
                        limit
                    } else {
                        usize::MAX
                    })
                {
                    let bonus = entry.context_score(start, evidence);
                    for (slot, ending) in paths[index + 1].iter().enumerate() {
                        pending.push((
                            entry.units.iter(),
                            Sentence {
                                units: &entry.units,
                                gap: if !ending.units.is_empty() && separator(gap) {
                                    ""
                                } else {
                                    gap
                                },
                                next: (index + 1, slot),
                                rank: ending.rank,
                                selection_id: ending.selection_id,
                                score: entry.score + bonus + ending.score,
                                segments: 1 + ending.segments,
                            },
                        ));
                    }
                }
            }
            // Copied Latin tokens precede Hanzi. Copied Hanzi follow pinyin,
            // including every phrase still crossing this position.
            let copy_rank = if reverse {
                0
            } else {
                LIMIT + pending.len() + 1
            };
            let mut best = advance::<LIMIT>(&mut pending, selection.contains(&index));
            if best.is_empty() {
                let reading =
                    self.unknown_reading(tokens[index].0, model, chars, index, locks.get(&index));
                if locks.get(&index).is_some_and(|lock| Some(lock) != reading) {
                    continue;
                }
                let mut endings: Vec<_> = paths[index + 1].iter().enumerate().collect();
                endings.sort_by_key(|(_, ending)| ending.rank);
                for (rank, (slot, ending)) in endings.into_iter().enumerate() {
                    best.push(Sentence {
                        units: reading.map_or(&[], std::slice::from_ref),
                        gap,
                        next: (index + 1, slot),
                        rank: OutputRank(copy_rank + rank),
                        selection_id: if selection.contains(&index) {
                            SelectionId(rank)
                        } else {
                            ending.selection_id
                        },
                        score: self.log_unit_probability + ending.score,
                        segments: 1 + ending.segments,
                    });
                }
            }
            paths[index] = Sentence::top_results::<LIMIT>(best);
        }
        paths[0]
            .iter()
            .map(|first| first.aligned(tokens, &paths))
            .collect()
    }
}

pub struct Unit<'a> {
    pub source: &'a str,
    pub value: &'a str,
    pub gap: &'a str,
}

#[must_use]
pub fn syllable_count(text: &str) -> usize {
    tokenize(text, true)
        .iter()
        .filter(|(word, _)| !word.is_empty() && word.chars().all(char::is_lowercase))
        .count()
}

fn tokenize(text: &str, reverse: bool) -> Vec<(&str, &str)> {
    if !reverse {
        return text
            .char_indices()
            .map(|(i, c)| (&text[i..i + c.len_utf8()], ""))
            .collect();
    }
    let is_letter = |c: char| {
        c.is_ascii_alphabetic()
            || matches!(c, 'À'..='Ö' | 'Ø'..='ö' | 'ø'..='ɏ' | '\u{300}'..='\u{36f}' | '\u{1e00}'..='\u{1eff}')
    };
    let mut rest = text;
    let mut syllables = Vec::new();
    while !rest.is_empty() {
        let (word, tail) = rest.split_at(rest.find(|c| !is_letter(c)).unwrap_or(rest.len()));
        let (gap, next) = tail.split_at(tail.find(is_letter).unwrap_or(tail.len()));
        syllables.push((word, gap));
        rest = next;
    }

    syllables
}

fn separator(gap: &str) -> bool {
    !gap.is_empty() && gap.bytes().all(|b| b == b' ')
}

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct OutputRank(usize);

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
struct SelectionId(usize);

#[derive(Default)]
struct Sentence<'a> {
    units: &'a [String],
    gap: &'a str,
    next: (usize, usize),
    rank: OutputRank,
    selection_id: SelectionId,
    score: f64,
    segments: usize,
}

fn advance<'a, const LIMIT: usize>(
    pending: &mut Vec<(std::slice::Iter<'a, String>, Sentence<'a>)>,
    selected: bool,
) -> Vec<Sentence<'a>> {
    // Rank full outputs for Unicode ties, and selected outputs separately
    // so an unrelated ambiguity cannot crowd out a correction.
    pending.sort_unstable_by_key(|(units, path)| (units.clone().next_back(), path.rank));
    let mut rank = LIMIT;
    let mut previous = None;
    let mut projections = HashMap::new();
    let mut best = Vec::new();
    pending.retain_mut(|(units, path)| {
        let unit = units.next_back();
        let key = (unit, path.rank);
        if previous != Some(key) {
            rank += 1;
            previous = Some(key);
        }
        path.rank = OutputRank(rank);
        if selected {
            let id = SelectionId(projections.len() + LIMIT);
            path.selection_id = *projections.entry((unit, path.selection_id)).or_insert(id);
        }
        if units.len() == 0 {
            best.push(std::mem::take(path));
            false
        } else {
            true
        }
    });

    best
}

impl<'a> Sentence<'a> {
    fn aligned(&self, tokens: &[(&'a str, &'a str)], paths: &[Vec<Self>]) -> Vec<Unit<'a>> {
        let mut row = Vec::with_capacity(tokens.len());
        let mut path = self;
        while path.next.0 != 0 {
            let (end, slot) = path.next;
            let start = row.len();
            for (index, &(source, _)) in tokens.iter().enumerate().take(end).skip(row.len()) {
                row.push(Unit {
                    source,
                    value: path.units.get(index - start).map_or(source, String::as_str),
                    gap: if index + 1 == end { path.gap } else { "" },
                });
            }
            path = &paths[end][slot];
        }
        row
    }

    fn top_results<const LIMIT: usize>(mut candidates: Vec<Self>) -> Vec<Self> {
        // Anchor rounding at the best remaining score. Pairwise tolerances
        // would make the sort order nontransitive.
        candidates.sort_by(|a, b| b.score.total_cmp(&a.score));
        let mut results = Vec::new();
        while let Some(first) = candidates.first() {
            let rounding = 4.0 * f64::EPSILON * first.score.abs();
            let tied = 1 + candidates[1..].partition_point(|s| first.score - s.score <= rounding);
            candidates[..tied]
                .sort_by(|a, b| a.segments.cmp(&b.segments).then(a.rank.cmp(&b.rank)));
            for candidate in candidates.drain(..tied) {
                if results
                    .iter()
                    .any(|s: &Self| s.selection_id == candidate.selection_id)
                {
                    continue;
                }
                results.push(candidate);
                if results.len() == LIMIT {
                    return results;
                }
            }
        }
        results
    }
}

#[derive(serde::Deserialize)]
pub struct Example {
    pub hanzi: String,
    #[serde(default)]
    pinyin: String,
    #[serde(default)]
    answers: Vec<String>,
    #[serde(default)]
    negative: String,
    pub readings: Vec<Vec<String>>,
}

type Votes = HashMap<String, f64>;

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Side {
    Left,
    Right,
}

#[derive(Default)]
struct Ranker {
    adjacent: HashMap<String, HashMap<String, [Votes; 2]>>,
    context: HashMap<String, HashMap<(Side, String), Votes>>,
}

impl Ranker {
    fn observe_phrase(&mut self, key: &str, entries: &[Entry]) {
        let syllables: Vec<_> = key.split_whitespace().rev().collect();
        for (i, pair) in syllables.windows(2).enumerate() {
            let counts = self
                .adjacent
                .entry(pair[0].to_owned())
                .or_default()
                .entry(pair[1].to_owned())
                .or_default();
            for entry in entries {
                for (votes, unit) in counts.iter_mut().zip(&entry.units[i..]) {
                    vote(votes, unit, 1.0);
                }
            }
        }
    }

    fn observe(&mut self, example: &Example) {
        let input: Vec<_> = example.pinyin.split_whitespace().collect();
        for answer in &example.answers {
            for (i, (good, bad)) in answer.chars().zip(example.negative.chars()).enumerate() {
                if good == bad {
                    continue;
                }
                let Some(target) = input.get(i) else { continue };
                let features = self.context.entry((*target).to_owned()).or_default();
                for (j, other) in input.iter().enumerate() {
                    if i == j {
                        continue;
                    }
                    let side = if j < i { Side::Left } else { Side::Right };
                    let weights = features.entry((side, (*other).to_owned())).or_default();
                    vote(weights, &good.to_string(), 1.0);
                    vote(weights, &bad.to_string(), -1.0);
                }
            }
        }
    }

    fn score(&self, tokens: &[(&str, &str)]) -> Vec<Votes> {
        let mut scores = vec![Votes::new(); tokens.len()];
        for (i, pair) in tokens.windows(2).enumerate() {
            if !separator(pair[0].1) {
                continue;
            }
            if let Some(counts) = self
                .adjacent
                .get(pair[0].0)
                .and_then(|next| next.get(pair[1].0))
            {
                for (output, votes) in scores[i..].iter_mut().zip(counts) {
                    for (unit, count) in votes {
                        vote(output, unit, count.ln_1p());
                    }
                }
            }
        }

        // Two passes keep the cost linear in the input length, even for repeated syllables.
        for side in [Side::Left, Side::Right] {
            let mut seen = std::collections::HashSet::new();
            for pos in 0..tokens.len() {
                let i = match side {
                    Side::Left => pos,
                    Side::Right => tokens.len() - 1 - pos,
                };
                let (word, gap) = tokens[i];
                if side == Side::Right && !separator(gap) {
                    seen.clear();
                }
                if let Some(features) = self.context.get(word) {
                    for ((direction, other), weights) in features {
                        if *direction == side && seen.contains(other.as_str()) {
                            for (unit, weight) in weights {
                                vote(&mut scores[i], unit, 2.0 * weight);
                            }
                        }
                    }
                }
                seen.insert(word);
                if side == Side::Left && !separator(gap) {
                    seen.clear();
                }
            }
        }
        scores
    }
}

#[derive(Default)]
struct Model {
    reverse: Ranker,
    // Direction distinguishes the left neighbor from the right one.
    adjacent: HashMap<(char, Side, char), Votes>,
    sentence: HashMap<char, HashMap<char, Votes>>,
    inventory: Votes,
    allowed: HashMap<char, std::collections::HashSet<String>>,
    prior: Option<String>,
    learned: HashMap<char, Votes>,
    neighbors: HashMap<(Side, char), Votes>,
}

fn vote(votes: &mut Votes, reading: &str, weight: f64) {
    *votes.entry(reading.to_owned()).or_default() += weight;
}

fn neighbors(chars: &[char], i: usize) -> impl Iterator<Item = (Side, char)> + '_ {
    [(Side::Left, i.wrapping_sub(1)), (Side::Right, i + 1)]
        .into_iter()
        .filter_map(|(side, index)| Some((side, *chars.get(index)?)))
}

fn highest_score<'a>(scores: impl Iterator<Item = (&'a String, f64)>) -> Option<&'a String> {
    scores
        .max_by(|(a, x), (b, y)| x.total_cmp(y).then(b.cmp(a)))
        .map(|(reading, _)| reading)
}

impl Model {
    fn score_tokens(&self, tokens: &[(&str, &str)]) -> (Vec<char>, Vec<Votes>) {
        let chars: Vec<_> = tokens
            .iter()
            .filter_map(|token| token.0.chars().next())
            .collect();
        let mut evidence = Vec::with_capacity(chars.len());
        for sentence in chars
            .split_inclusive(|c| matches!(c, '。' | '！' | '？' | '.' | '!' | '?' | '\n' | '\r'))
        {
            let context = sentence.iter().copied().collect();
            evidence.extend((0..sentence.len()).map(|i| self.evidence(sentence, i, &context)));
        }
        (chars, evidence)
    }

    fn observe(&mut self, chars: &[char], readings: &[String], verified: bool) {
        for (i, (&target, reading)) in chars.iter().zip(readings).enumerate() {
            let weight = if verified { 8.0 } else { 1.0 };
            if !verified {
                self.allowed
                    .entry(target)
                    .or_default()
                    .insert(reading.clone());
            }
            vote(&mut self.inventory, reading, weight);
            for (side, other) in neighbors(chars, i) {
                vote(
                    self.adjacent.entry((target, side, other)).or_default(),
                    reading,
                    weight,
                );
                vote(
                    self.neighbors.entry((side, other)).or_default(),
                    reading,
                    weight,
                );
            }
            if verified {
                vote(self.learned.entry(target).or_default(), reading, 1.0);
                for &other in chars {
                    if other != target {
                        vote(
                            self.sentence
                                .entry(target)
                                .or_default()
                                .entry(other)
                                .or_default(),
                            reading,
                            1.0,
                        );
                    }
                }
            }
        }
    }

    fn predict(&self, chars: &[char], i: usize) -> Option<&String> {
        // Only readings with positive evidence can beat the most frequent prior.
        let mut candidates = HashMap::new();
        if let Some(prior) = &self.prior {
            candidates.insert(prior, 0.0);
        }
        if let Some(votes) = self.learned.get(&chars[i]) {
            for (reading, count) in votes {
                candidates.insert(reading, 10.0 * count);
            }
        }
        for (side, other) in neighbors(chars, i) {
            if let Some(votes) = self.neighbors.get(&(side, other)) {
                for (reading, count) in votes {
                    *candidates.entry(reading).or_default() += count.ln_1p();
                }
            }
        }
        highest_score(candidates.into_iter().map(|(reading, score)| {
            (
                reading,
                0.1_f64.mul_add(self.inventory[reading].ln_1p(), score),
            )
        }))
    }

    fn evidence(
        &self,
        chars: &[char],
        i: usize,
        context: &std::collections::HashSet<char>,
    ) -> Votes {
        let mut scores = Votes::new();
        for (side, other) in neighbors(chars, i) {
            if let Some(votes) = self.adjacent.get(&(chars[i], side, other)) {
                for (reading, count) in votes {
                    vote(&mut scores, reading, count.ln_1p());
                }
            }
        }
        for (other, votes) in self.sentence.get(&chars[i]).into_iter().flatten() {
            if context.contains(other) {
                for (reading, count) in votes {
                    vote(&mut scores, reading, 0.25 * count.ln_1p());
                }
            }
        }
        scores
    }
}

impl Dictionary {
    /// Trains the enabled conversion models from dictionary phrases and aligned examples.
    ///
    /// # Errors
    ///
    /// Returns an error if a training line cannot be decoded as an example.
    pub fn contextual(mut self, training: &str) -> Result<Self, serde_json::Error> {
        let mut model = Model::default();
        for (key, entries) in &self.words {
            let chars: Vec<_> = key.chars().rev().collect();
            for entry in entries {
                model.observe(&chars, &entry.units, false);
            }
        }
        for (key, entries) in &self.hanzi {
            model.reverse.observe_phrase(key, entries);
        }
        for line in training.lines() {
            let example: Example = serde_json::from_str(line)?;
            if self.mode == IndexMode::Both {
                model.reverse.observe(&example);
            }
            let chars: Vec<_> = example.hanzi.chars().collect();
            for readings in example.readings {
                model.observe(&chars, &readings, true);
            }
        }
        model.prior = highest_score(
            model
                .inventory
                .iter()
                .map(|(reading, count)| (reading, *count)),
        )
        .cloned();
        self.model = Some(model);
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use googletest::prelude::{assert_that, eq};

    use super::Dictionary;

    #[test]
    fn locks_inventory_readings_on_an_unknown_character() -> Result<(), serde_json::Error> {
        let dictionary =
            Dictionary::new("甲 甲 [jia3] /first/\n乙 乙 [yi3] /second/", "").contextual("")?;
        for reading in ["jiǎ", "yǐ"] {
            let locks = std::collections::HashMap::from([(0, reading.to_owned())]);
            let rows = dictionary.correct("丙", false, &locks, 0..1);
            assert_that!(rows[0][0].value, eq(reading));
        }
        Ok(())
    }

    #[test]
    fn accepts_a_phrase_reading_in_isolation_but_rejects_an_unrelated_lock()
    -> Result<(), serde_json::Error> {
        let d = Dictionary::new("個 个 [ge4] /individual/\n一個 一个 [yi1 ge5] /one/", "")
            .contextual("")?;
        for value in ["ge", "yī"] {
            let locks = std::collections::HashMap::from([(0, value.to_owned())]);
            for rows in [
                d.correct("个", false, &locks, 0..1),
                d.dictionary_only("个", false, &locks, 0..1),
            ] {
                assert_that!(rows.is_empty(), eq(value == "yī"));
                if value == "ge" {
                    assert_that!(rows[0][0].value, eq("ge"));
                }
            }
        }
        Ok(())
    }

    #[test]
    fn distinguishes_a_result_from_an_ongoing_action() {
        let dictionary = Dictionary::new("找著 找着 [zhao3 zhao2] /find/", "");
        let mut readings = ["zhǎo", "zhe", "kàn", "zhe"].map(String::from);
        dictionary.restore_resultatives("找着看着", &mut readings);
        assert_that!(readings.join(" "), eq("zhǎo zháo kàn zhe"));
    }

    #[test]
    fn uses_distant_context_to_rank_known_readings() -> Result<(), serde_json::Error> {
        let dictionary = Dictionary::new("行 行 [xing2] /walk/\n行 行 [hang2] /bank/", "")
            .contextual(
                r#"{"hanzi":"银行","readings":[["yín","háng"]]}
{"hanzi":"行人","readings":[["xíng","rén"]]}"#,
            )?;
        assert_that!(dictionary.convert("银…行")[2], eq("háng"));
        assert_that!(dictionary.convert("人…行")[2], eq("xíng"));
        let both = dictionary.convert("银…行。人…行");
        assert_that!((both[2], both[6]), eq(("háng", "xíng")));
        Ok(())
    }

    #[test]
    fn aligns_citation_and_neutral_tones_with_mixed_text() {
        let dictionary = Dictionary::new(
            "覺得 觉得 [jue2 de5] /feel/\n女 女 [nu:3] /woman/\n水 水 [shui3] /water/",
            "",
        );
        assert_that!(
            dictionary.convert("AI 觉得女水!\n龘1"),
            eq(&vec![
                "A", "I", " ", "jué", "de", "nǚ", "shuǐ", "!", "\n", "龘", "1"
            ])
        );
    }

    #[test]
    fn copies_characters_without_a_pronunciation() {
        let dictionary = Dictionary::new("働 働 [xx5] /work/", "");
        assert_that!(dictionary.convert("働"), eq(&vec!["働"]));
    }

    #[test]
    fn copies_contracted_entries_without_a_single_reading() {
        let dictionary = Dictionary::new("兙 兙 [shi2ke4] /cg/\n兛 兛 [qian1ke4] /kg/", "");
        assert_that!(dictionary.convert("兙兛"), eq(&vec!["兙", "兛"]));
    }

    #[test]
    fn aligns_repeated_readings_across_tied_segmentations() {
        let dictionary = Dictionary::new(
            "人 人 [ren2] /person/\n人人 人人 [ren2 ren2] /everyone/",
            "人 1 n\n人人 1 n",
        );
        let input = "人".repeat(15_999);
        assert_that!(dictionary.convert(&input), eq(&vec!["rén"; 15_999]));
    }

    #[test]
    fn ignores_incomplete_entries_without_losing_valid_readings() {
        let entries = "invalid\n甲 [jia3] /missing head/\n乙 乙 [yi3\n丙 丙 [bing3] /third/";
        let dictionary = Dictionary::new(entries, "");
        assert_that!(dictionary.convert("甲乙丙"), eq(&vec!["甲", "乙", "bǐng"]));
    }

    #[test]
    fn orders_readings_before_copied_hanzi_in_tied_sentences() {
        let entries =
            "甲 甲 [jia1] /first/\n甲乙 甲乙 [jia1 yi1] /pair/\n乙丙 乙丙 [yi1 bing1] /pair/";
        let dictionary = Dictionary::new(entries, "");
        assert_that!(dictionary.convert("甲乙丙"), eq(&vec!["jiā", "yī", "bīng"]));
    }

    #[test]
    fn resolves_equal_length_paths_by_the_first_different_reading() {
        let entries = "甲 甲 [jia3] /first/\n乙丙 乙丙 [yi3 bing3] /pair/\n甲乙 甲乙 [jia3 yi4] /pair/\n丙 丙 [bing3] /third/";
        let dictionary = Dictionary::new(entries, "甲 1 n\n乙丙 1 n\n甲乙 1 n\n丙 1 n");
        assert_that!(dictionary.convert("甲乙丙"), eq(&vec!["jiǎ", "yì", "bǐng"]));
    }

    #[test]
    fn substitutes_whole_phrases_without_crossing_gaps() {
        let dictionary = Dictionary::new(
            "河北 河北 [He2 bei3]\n喝杯 喝杯 [he1 bei1]\n河 河 [he2]\n北 北 [bei3]",
            "",
        );
        let variants = dictionary.substitutions("AI he bei。", "AI 河北。");
        assert_that!(variants.contains(&"AI 喝杯。".to_owned()), eq(true));
        assert_that!(
            dictionary.substitutions("he，bei", "河，北").is_empty(),
            eq(true)
        );
    }

    #[test]
    fn context_can_recover_a_homophone_below_the_search_limit() {
        let entries = "甲加家假价架佳嘉贾夹嫁驾稼钾颊伽荚"
            .chars()
            .map(|c| format!("{c} {c} [jia1]"))
            .collect::<Vec<_>>()
            .join("\n");
        let dictionary = Dictionary::new(&entries, "");
        let original = dictionary.reverse_candidates("jia");
        let target = "驾".to_owned();
        assert_that!(original.contains(&target), eq(false));
        let votes = [super::Votes::from([(target.clone(), 10.0)])];
        let ranked = dictionary.context_candidates("jia", &votes);
        assert_that!(ranked.first(), eq(Some(&target)));
    }

    #[test]
    fn wider_search_keeps_the_five_result_interface() {
        let dictionary = Dictionary::new(
            "嘛 嘛 [ma5]\n媽 妈 [ma1]\n馬 马 [ma3]\n麻 麻 [ma2]\n罵 骂 [ma4]\n碼 码 [ma3]",
            "",
        );
        let wide = dictionary.reverse_candidates("ma ma");
        assert_that!(wide.len(), eq(16));
        assert_that!(dictionary.reverse("ma ma"), eq(&wide[..5].to_vec()));
    }

    #[test]
    fn ranks_distinct_sentences_including_names() {
        let entries = "王 王 [Wang2] /surname/
王 王 [wang4] /rule/
莉 莉 [li4] /jasmine/
力 力 [li4] /strength/
王力 王力 [Wang2 Li4] /name/
李 李 [li3] /plum/
里 里 [li3] /inside/
立 立 [li4] /stand/
丽 丽 [li4] /beautiful/";
        let dictionary = Dictionary::new(entries, "王 50 n\n莉 20 n\n王力 8 n\n力 30 n");
        assert_that!(
            dictionary.reverse("wang li"),
            eq(&["王力", "王莉", "王丽", "王李", "王立"]
                .map(String::from)
                .to_vec())
        );
    }

    #[test]
    fn preserves_text_outside_converted_syllables() {
        let dictionary = Dictionary::new(
            "愛 爱 [ai4] /love/\n女 女 [nu:3] /woman/\n兙 兙 [shi2ke4] /cg/",
            "",
        );
        assert_that!(
            dictionary.reverse(" AI ai2, ai nü! ai\u{30c}\nxyz  ai shi ke."),
            eq(&vec![
                " AI 爱2, 爱女! ai\u{30c}\nxyz  爱 shi ke.".to_owned()
            ])
        );
    }

    #[test]
    fn prefers_a_phrase_over_an_equally_likely_pair_in_unicode_order() {
        let entries = "佳 佳 [jia1] /good/\n衣 衣 [yi1] /clothing/\n嘉义 嘉义 [Jia1 yi4] /place/";
        let dictionary = Dictionary::new(entries, "佳 4 n\n衣 4 n\n丙 8 n");
        assert_that!(
            dictionary.reverse("jia yi"),
            eq(&vec!["嘉义".to_owned(), "佳衣".to_owned()])
        );
    }

    #[test]
    fn ranks_five_sentences_at_the_request_limit() {
        let dictionary = Dictionary::new(
            "啊 啊 [a1] /ah/\n阿 阿 [a1] /ah/\n呵 呵 [a1] /ah/\n嗄 嗄 [a2] /what/\n腌 腌 [a1] /pickle/",
            "",
        );
        let sentences = dictionary.reverse(&"a ".repeat(32_768));
        assert_that!(sentences.len(), eq(5));
        assert_that!(&sentences[0], eq(&format!("{} ", "呵".repeat(32_768))));
    }

    #[test]
    fn collapses_overlapping_phrases_at_the_request_limit() {
        let dictionary = Dictionary::new(
            "人 人 [ren2] /person/\n人人 人人 [ren2 ren2] /everyone/",
            "人 1 n\n人人 1 n",
        );
        assert_that!(
            dictionary.reverse(&"ren ".repeat(16_384)),
            eq(&vec![format!("{} ", "人".repeat(16_384))])
        );
    }

    const WORDS: &str = "甲 甲 [jia5] /first/
乙 乙 [yi3] /second/
甲乙 甲乙 [jia4 yi4] /pair/
甲乙 甲乙 [jia1 yi1] /alternative/";

    #[test]
    fn frequent_characters_beat_a_rare_phrase() {
        let dictionary = Dictionary::new(WORDS, "甲 40 n\n乙 40 n");
        assert_that!(dictionary.convert("甲乙"), eq(&vec!["jia", "yǐ"]));
    }

    #[test]
    fn equal_probabilities_favor_fewer_segments_then_unicode_order() {
        let dictionary = Dictionary::new(WORDS, "甲 4 n\n乙 4 n\n丙 8 n");
        assert_that!(dictionary.convert("甲乙"), eq(&vec!["jià", "yì"]));
    }

    #[test]
    fn ranks_compatible_names_using_distant_context() -> Result<(), serde_json::Error> {
        let dictionary = Dictionary::new(
            "林 林 [lin2] /forest/\n安 安 [an1] /safe/\n岸 岸 [an4] /bank/\n来 来 [lai2] /come/\n河 河 [he2] /river/",
            "岸 100 n\n安 10 n",
        ).contextual(r#"{"hanzi":"林安来","pinyin":"lin an lai","answers":["林安来"],"negative":"林岸来","readings":[]}"#)?;
        assert_that!(dictionary.reverse("an! lai"), eq(vec!["岸! 来", "安! 来"]));
        assert_that!(
            dictionary.reverse("an lin lai"),
            eq(vec!["安林来", "岸林来"])
        );
        assert_that!(
            dictionary.reverse("an lin he"),
            eq(vec!["岸林河", "安林河"])
        );
        Ok(())
    }
}
