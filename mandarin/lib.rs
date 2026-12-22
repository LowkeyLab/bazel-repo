use std::collections::HashMap;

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

pub struct Dictionary {
    hanzi: HashMap<String, Vec<(String, f64)>>,
    words: HashMap<String, (f64, Vec<String>)>,
    log_unit_probability: f64,
    longest: usize,
}

impl Dictionary {
    pub fn new(cedict: &str, counts: &str) -> Self {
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
        let mut words = HashMap::new();
        let mut hanzi = HashMap::<String, Vec<(String, f64)>>::new();
        let mut longest = 0;
        for line in cedict.lines().filter(|line| !line.starts_with('#')) {
            let Some((heads, rest)) = line.split_once(" [") else {
                continue;
            };
            let Some((_, word)) = heads.split_once(' ') else {
                continue;
            };
            if !word
                .chars()
                .all(|c| matches!(c,'㐀'..='䶿'|'一'..='鿿'|'〇'|'𠀀'..='𲎯'))
            {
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
                // Reverse lookup walks backward from each phrase ending.
                let key = reading
                    .split_whitespace()
                    .rev()
                    .map(|raw| raw[..raw.len() - 1].to_lowercase().replace("u:", "ü"))
                    .collect::<Vec<_>>()
                    .join(" ");
                hanzi.entry(key).or_default().push((word.to_owned(), score));
                // Every reading of a headword has the same frequency and suffix.
                let (_, reading) = words
                    .entry(word.to_owned())
                    .or_insert_with(|| (score, syllables.clone()));
                if syllables < *reading {
                    *reading = syllables;
                }
            }
        }
        for matches in hanzi.values_mut() {
            matches.sort_by(|(a, x), (b, y)| y.total_cmp(x).then(a.cmp(b)));
            matches.dedup();
            // All words with the same key share the same possible suffixes.
            matches.truncate(RESULT_LIMIT);
        }
        Self {
            hanzi,
            words,
            log_unit_probability,
            longest,
        }
    }

    #[must_use]
    pub fn reverse(&self, text: &str) -> Vec<String> {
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
        let mut paths: Vec<Vec<Sentence>> = (0..=syllables.len()).map(|_| Vec::new()).collect();
        paths[syllables.len()].push(Sentence::default());
        let mut pending = Vec::new();
        for index in (0..syllables.len()).rev() {
            let (token, gap) = syllables[index];
            let mut key = String::new();
            for start in (0..=index).rev().take(self.longest) {
                if start != index {
                    if !separator(syllables[start].1) {
                        break;
                    }
                    key.push(' ');
                }
                key.push_str(syllables[start].0);
                if let Some(matches) = self.hanzi.get(&key) {
                    for (word, score) in matches {
                        for (slot, ending) in paths[index + 1].iter().enumerate() {
                            pending.push((
                                word.chars(),
                                Sentence {
                                    converted: true,
                                    word,
                                    gap: if ending.converted && separator(gap) {
                                        ""
                                    } else {
                                        gap
                                    },
                                    next: (index + 1, slot),
                                    rank: ending.rank,
                                    score: score + ending.score,
                                    segments: 1 + ending.segments,
                                },
                            ));
                        }
                    }
                }
            }

            // Advance every overlapping phrase by one character. Equal characters
            // and equal suffix ranks identify the same output across segmentations.
            pending.sort_unstable_by_key(|(chars, path)| (chars.clone().next_back(), path.rank));
            let mut rank = 0;
            let mut previous = None;
            let mut best = Vec::new();
            pending.retain_mut(|(chars, path)| {
                let key = (chars.next_back(), path.rank);
                if previous != Some(key) {
                    rank += 1;
                    previous = Some(key);
                }
                path.rank = rank;
                if chars.as_str().is_empty() {
                    best.push(std::mem::take(path));
                    false
                } else {
                    true
                }
            });
            if best.is_empty() {
                // Copied Latin tokens sort before Hanzi. Reserve the first
                // ranks for them when a longer phrase also spans this slot.
                for (_, path) in &mut pending {
                    path.rank += RESULT_LIMIT;
                }
                let mut endings: Vec<_> = paths[index + 1].iter().enumerate().collect();
                endings.sort_by_key(|(_, ending)| ending.rank);
                for (rank, (slot, ending)) in endings.into_iter().enumerate() {
                    best.push(Sentence {
                        converted: false,
                        word: token,
                        gap,
                        next: (index + 1, slot),
                        rank,
                        score: self.log_unit_probability + ending.score,
                        segments: 1 + ending.segments,
                    });
                }
            }
            paths[index] = Sentence::top_results(best);
        }
        paths[0]
            .iter()
            .map(|s| s.output(&paths).collect())
            .collect()
    }

    pub fn convert<'a>(&'a self, text: &'a str) -> Vec<&'a str> {
        let offsets: Vec<_> = text
            .char_indices()
            .map(|(i, _)| i)
            .chain([text.len()])
            .collect();
        let n = offsets.len() - 1;
        let mut paths = vec![Path::default(); n + 1];
        for start in (0..n).rev() {
            let mut best = None;
            for end in start + 1..=n.min(start + self.longest) {
                let Some((score, reading)) = self.words.get(&text[offsets[start]..offsets[end]])
                else {
                    continue;
                };
                let candidate = Path {
                    score: paths[end].score + score,
                    segments: paths[end].segments + 1,
                    reading: reading.iter().map(String::as_str).collect(),
                    end,
                };
                if best
                    .as_ref()
                    .is_none_or(|current| candidate.better_than(current, &paths))
                {
                    best = Some(candidate);
                }
            }
            paths[start] = best.unwrap_or_else(|| Path {
                score: paths[start + 1].score + self.log_unit_probability,
                segments: paths[start + 1].segments + 1,
                reading: vec![&text[offsets[start]..offsets[start + 1]]],
                end: start + 1,
            });
        }
        paths[0].output(&paths).copied().collect()
    }
}

fn separator(gap: &str) -> bool {
    !gap.is_empty() && gap.bytes().all(|b| b == b' ')
}

#[derive(Default)]
struct Sentence<'a> {
    converted: bool,
    word: &'a str,
    gap: &'a str,
    next: (usize, usize),
    rank: usize,
    score: f64,
    segments: usize,
}

impl Sentence<'_> {
    fn output<'a>(&'a self, paths: &'a [Vec<Self>]) -> impl Iterator<Item = &'a str> {
        std::iter::successors(Some(self), |s| {
            let (row, rank) = s.next;
            (row != 0).then(|| &paths[row][rank])
        })
        .flat_map(|s| [s.word, s.gap])
    }

    fn top_results(mut candidates: Vec<Self>) -> Vec<Self> {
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
                if results.iter().any(|s: &Self| s.rank == candidate.rank) {
                    continue;
                }
                results.push(candidate);
                if results.len() == RESULT_LIMIT {
                    return results;
                }
            }
        }
        results
    }
}

#[derive(Clone, Default)]
struct Path<'a> {
    score: f64,
    segments: usize,
    reading: Vec<&'a str>,
    end: usize,
}

impl<'a> Path<'a> {
    fn output<'b>(&'b self, paths: &'b [Self]) -> impl Iterator<Item = &'b &'a str> + 'b {
        std::iter::successors(Some(self), |path| (path.end != 0).then(|| &paths[path.end]))
            .flat_map(|path| path.reading.iter())
    }

    fn better_than(&self, other: &Self, paths: &[Self]) -> bool {
        // Equal products can round differently when adding logarithms.
        let rounding = 4.0 * f64::EPSILON * self.score.abs().max(other.score.abs());
        if (self.score - other.score).abs() > rounding {
            return self.score > other.score;
        }
        if self.segments != other.segments {
            return self.segments < other.segments;
        }
        // Both paths cover the same characters. Once they reach the same
        // slot in a stored path, all remaining readings are shared.
        for (left, right) in self.output(paths).zip(other.output(paths)) {
            if std::ptr::eq(left, right) {
                break;
            }
            if left != right {
                return left < right;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use googletest::prelude::{assert_that, eq};

    use super::Dictionary;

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
    fn resolves_equal_length_paths_by_the_first_different_reading() {
        let entries = "甲 甲 [jia3] /first/\n乙丙 乙丙 [yi3 bing3] /pair/\n甲乙 甲乙 [jia3 yi4] /pair/\n丙 丙 [bing3] /third/";
        let dictionary = Dictionary::new(entries, "甲 1 n\n乙丙 1 n\n甲乙 1 n\n丙 1 n");
        assert_that!(dictionary.convert("甲乙丙"), eq(&vec!["jiǎ", "yì", "bǐng"]));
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
}
