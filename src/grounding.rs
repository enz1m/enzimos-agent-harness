// SPDX-License-Identifier: MIT
//! Checks that a date, a time or an address in a call was said by the person or read
//! before. It stops a call only when everything said is understood, and lets it through
//! otherwise. It never picks a value and never allows anything.
use serde_json::{Map, Value};

/// Starts every answer of this module, so that it reaches the model as written.
pub(crate) const NOT_DONE: &str = "Not done: ";

const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];
const NUMBERS: [&str; 17] = [
    "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven",
    "twelve", "fifteen", "twenty", "thirty", "forty", "fifty",
];
/// Words before a time.
const AT: [&str; 10] = [
    "at", "by", "from", "around", "about", "to", "for", "until", "till", "it",
];

type Day = (Option<u32>, u32, u32);
type Time = (u32, bool);

/// The dates and times in a text, and whether it says others that are not understood.
#[derive(Default)]
struct Said {
    days: Vec<Day>,
    /// Minutes of the day, and whether the half of the day is certain.
    times: Vec<Time>,
    /// Starts and ends said together, as in "19:00 to 20:30".
    spans: Vec<(Time, Time)>,
    /// Minutes an event should last.
    lengths: Vec<u32>,
    other_day: bool,
    other_time: bool,
    other_length: bool,
}

/// Whether a time that was said can mean this minute of the day.
fn means((time, sure): Time, minute: u32) -> bool {
    time == minute || (!sure && (time + 720) % 1440 == minute)
}

fn month(word: &str) -> Option<u32> {
    let word = if word == "sept" { "sep" } else { word };
    (word.len() >= 3)
        .then(|| {
            MONTHS
                .iter()
                .position(|month| *month == word || (word.len() == 3 && month.starts_with(word)))
        })
        .flatten()
        .and_then(|at| u32::try_from(at + 1).ok())
}

fn number(word: &str) -> Option<u32> {
    (word.len() <= 4 && word.bytes().all(|b| b.is_ascii_digit()))
        .then(|| word.parse().ok())
        .flatten()
}

fn day_number(word: &str) -> Option<u32> {
    let bare = ["st", "nd", "rd", "th"]
        .iter()
        .find_map(|end| word.strip_suffix(end))
        .unwrap_or(word);
    number(bare).filter(|day| (1..=31).contains(day))
}

/// `7:30`, `7.30pm`, `19h30` and `7pm`.
fn clock(word: &str, half: Option<&str>) -> Option<Time> {
    let (word, half) = match (word.strip_suffix("am"), word.strip_suffix("pm")) {
        (Some(word), _) => (word, Some("am")),
        (_, Some(word)) => (word, Some("pm")),
        _ => (word, half),
    };
    let (hour, minute) = match word.split_once([':', '.', 'h']) {
        Some((hour, minute)) if minute.len() == 2 => (number(hour)?, number(minute)?),
        Some(_) => return None,
        None => (half.and_then(|_| number(word))?, 0),
    };
    if hour > 23 || minute > 59 {
        return None;
    }
    Some(match half {
        Some("am") => (hour % 12 * 60 + minute, true),
        Some(_) => ((hour % 12 + 12) * 60 + minute, true),
        None => (hour * 60 + minute, hour > 12 || hour == 0),
    })
}

fn is_iso(word: &str) -> bool {
    word.len() == 10
        && word.bytes().enumerate().all(|(at, b)| {
            if at == 4 || at == 7 {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
}

fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .replace(['–', '—', '~'], " - ")
        .replace("a.m.", "am")
        .replace("p.m.", "pm")
        .replace("\\n", " ")
        .split(|c: char| {
            !(c.is_alphanumeric() || matches!(c, ':' | '.' | '/' | '-' | '\'' | '’' | '_' | '@'))
        })
        .flat_map(|word| {
            let word = word.trim_matches(|c: char| !c.is_alphanumeric());
            let (day, rest) = if word.is_char_boundary(10) && word.len() > 10 {
                word.split_at(10)
            } else {
                (word, "")
            };
            if is_iso(day) {
                vec![day.to_owned(), rest.trim_start_matches('t').to_owned()]
            } else if word.contains(['@', '_']) {
                vec![]
            } else {
                word.split('-').map(str::to_owned).collect()
            }
        })
        .filter(|word| !word.is_empty())
        .collect()
}

impl Said {
    fn read(&mut self, text: &str, person: bool) {
        let words = words(text);
        let mut used = vec![false; words.len()];
        let mut dates = vec![false; words.len()];
        let mut clocks: Vec<(usize, Time)> = Vec::new();
        let mut own = Said::default();
        for (at, word) in words.iter().enumerate() {
            let next = words.get(at + 1).map(String::as_str);
            if is_iso(word) {
                own.days.extend(day_parts(word));
                used[at] = true;
                dates[at] = true;
            } else if word.contains(['/', '.'])
                && let parts = word.split(['/', '.']).collect::<Vec<_>>()
                && (parts.len() == 3 || word.contains('/') && parts.len() == 2)
                && let Some((a, b)) = number(parts[0]).zip(number(parts[1]))
            {
                let year = parts.get(2).and_then(|year| number(year));
                let year = year.map(|year| if year < 100 { year + 2000 } else { year });
                own.days.extend([(year, a, b), (year, b, a)]);
                used[at] = true;
                dates[at] = true;
            } else if let Some(time) = clock(word, next.filter(|half| matches!(*half, "am" | "pm")))
            {
                clocks.push((at, time));
                used[at] = true;
            } else if word.len() == 4
                && let Some(digits) = number(word)
                && let (hour, minute) = (digits / 100, digits % 100)
                && hour < 24
                && minute < 60
                && let before = at.checked_sub(1).map_or("", |at| words[at].as_str())
                // Without such a word 2027 is a year.
                && (AT.contains(&before) || (person && !(1900..2100).contains(&digits)))
            {
                clocks.push((at, (hour * 60 + minute, true)));
                used[at] = true;
            } else if let Some(month) = month(word) {
                let mut days = Vec::new();
                let joins = |word: &str| matches!(word, "of" | "the" | "and" | "or" | "to");
                for way in [-1isize, 1] {
                    let mut place = at.checked_add_signed(way);
                    while let Some(near) = place
                        && let Some(word) = words.get(near)
                        && (joins(word) || day_number(word).is_some())
                    {
                        if let Some(day) = day_number(word) {
                            days.push(day);
                            used[near] = true;
                            dates[near] = true;
                        }
                        place = near.checked_add_signed(way);
                    }
                }
                let year = words[at + 1..]
                    .iter()
                    .take(3)
                    .find_map(|word| number(word).filter(|year| *year > 1900));
                // "May" and "march" are also ordinary words.
                own.other_day |= days.is_empty() && !matches!(word.as_str(), "may" | "march");
                // "9 to 11 March" also means the day between.
                if let Some((first, last)) = days.iter().min().zip(days.iter().max()) {
                    days = (*first..=*last).collect();
                }
                own.days
                    .extend(days.into_iter().map(|day| (year, month, day)));
            }
        }
        own.times.extend(clocks.iter().map(|(_, time)| *time));
        let tight = text
            .to_lowercase()
            .replace(['–', '—'], "-")
            .replace(char::is_whitespace, "");
        for pair in clocks.windows(2) {
            let [(first, start), (second, end)] = pair else {
                continue;
            };
            let between = &words[first + 1..*second];
            let joined = between
                .iter()
                .any(|word| matches!(word.as_str(), "to" | "until" | "till"))
                || tight.contains(&format!("{}-{}", words[*first..*second].concat(), words[*second]));
            if person
                && joined
                && between
                    .iter()
                    .all(|word| matches!(word.as_str(), "to" | "until" | "till" | "am" | "pm"))
            {
                own.spans.push((*start, *end));
            }
        }
        let has = |any: &[&str]| words.iter().any(|word| any.contains(&word.as_str()));
        let weekday = words.iter().enumerate().any(|(at, word)| {
            // "Friday 19 March" names one day, not a second one.
            if dates.iter().skip(at + 1).take(3).any(|date| *date) {
                return false;
            }
            ["mon", "tue", "wed", "thu", "fri", "sat", "sun"]
                .iter()
                .any(|day| word == day || (word.starts_with(day) && word.ends_with("day")))
                || ["tues", "weds", "wedn", "thur", "satur", "sund", "frid"]
                    .iter()
                    .any(|start| word.starts_with(start))
        });
        let spoken_time = [
            "noon",
            "midday",
            "midnight",
            "past",
            "quarter",
            "o'clock",
            "o’clock",
            "oclock",
        ];
        own.other_time |= has(&spoken_time);
        own.other_day |= has(&[
            "today",
            "tonight",
            "tomorrow",
            "tmrw",
            "tomorrow's",
            "today's",
            "tomorow",
            "tommorow",
            "tommorrow",
            "tomoz",
            "tmr",
            "tmw",
            "2moro",
            "tonite",
        ]) || (weekday && (person || own.days.is_empty()));
        if person {
            let amount = words.iter().any(|word| {
                word.contains(|c: char| c.is_ascii_digit()) || NUMBERS.contains(&word.as_str())
            }) || has(&[
                "a", "an", "half", "bit", "little", "slightly", "couple", "few",
            ]) && has(&[
                "hour", "hours", "bit", "little", "day", "days", "week", "weeks", "half",
                "minutes", "month",
            ]);
            let shifted = has(&["later", "earlier", "forward", "back"]) && amount;
            let related = words.iter().enumerate().any(|(at, word)| {
                word == "after" && words.get(at + 1).is_none_or(|next| next != "all")
            }) || has(&[
                "before", "same", "usual", "again", "between", "when", "then", "soon",
                "asap", "early", "late", "straight", "right", "once", "while", "during",
            ]);
            // "in 45 minutes", "an hour from now", "in half an hour"
            let until_then = words.iter().enumerate().any(|(at, word)| {
                (word == "in" || word == "within")
                    && words[at + 1..]
                        .iter()
                        .take(5)
                        .any(|unit| crate::local_desktop::duration_unit(unit).is_some())
            });
            own.other_day |= shifted
                || related
                || until_then
                || has(&[
                    "yesterday",
                    "week",
                    "weeks",
                    "weekend",
                    "weekly",
                    "month",
                    "months",
                    "year",
                    "day",
                    "days",
                    "daily",
                    "fortnight",
                    "next",
                    "following",
                    "coming",
                    "now",
                    "every",
                    "christmas",
                    "easter",
                    "eve",
                    "birthday",
                    "first",
                    "second",
                    "third",
                    "last",
                ])
                || (own.days.is_empty() && has(&["morning", "afternoon", "evening"]))
                || words
                    .iter()
                    .any(|word| word.ends_with("th") || word.ends_with("teenth"));
            own.other_time |= shifted
                || related
                || until_then
                || has(&[
                    "half",
                    "morning",
                    "afternoon",
                    "evening",
                    "tonight",
                    "night",
                    "lunch",
                    "lunchtime",
                    "breakfast",
                    "dinner",
                    "dinnertime",
                    "teatime",
                    "bedtime",
                    "now",
                    "all",
                    "sunrise",
                    "sunset",
                    "dawn",
                    "dusk",
                    "starts",
                    "start",
                    "ends",
                    "end",
                    "opens",
                    "closes",
                    "opening",
                    "closing",
                    "until",
                    "till",
                    "eod",
                    "brunch",
                    "supper",
                    "tea",
                ])
                || words
                    .windows(2)
                    .any(|pair| matches!(pair[0].as_str(), "first" | "last") && pair[1] == "thing");
            own.lengths(&words);
            own.other_length |= shifted
                || related
                || until_then
                || has(&["longer", "shorter", "extra", "extend", "every", "more", "less"]);
            for (at, word) in words.iter().enumerate() {
                let before = at.checked_sub(1).map_or("", |at| words[at].as_str());
                let unit = words
                    .get(at + 1)
                    .is_some_and(|unit| crate::local_desktop::duration_unit(unit).is_some());
                let after = words.get(at + 1).map_or("", String::as_str);
                let spoken = NUMBERS.contains(&word.as_str())
                    && (AT.contains(&before)
                        || NUMBERS.contains(&after)
                        || matches!(after, "sharp" | "ish"));
                // "8ish", "7p" and "17h" too: any figure that is not a length or a year.
                let loose = !used[at]
                    && word.starts_with(|c: char| c.is_ascii_digit())
                    && !number(word).is_some_and(|year| (1900..2100).contains(&year));
                if (spoken || loose) && !unit {
                    own.other_time = true;
                    own.other_length |= loose;
                    own.other_day |= loose && day_number(word).is_some();
                }
            }
        }
        self.days.append(&mut own.days);
        self.times.append(&mut own.times);
        self.spans.append(&mut own.spans);
        self.lengths.append(&mut own.lengths);
        self.other_length |= own.other_length;
        self.other_day |= own.other_day;
        self.other_time |= own.other_time;
    }
}

impl Said {
    /// What is wrong with the end of a calendar call when the end or the length was said.
    fn length(&self, arguments: &Value, create: bool) -> Option<String> {
        let time = |name: &str| clock(arguments[name].as_str()?, None).map(|(time, _)| time);
        let start = time("start")?;
        let named = time("end");
        let minutes = arguments["duration_minutes"]
            .as_u64()
            .and_then(|minutes| u32::try_from(minutes).ok())
            .or_else(|| named.map(|end| (end + 1440 - start) % 1440))
            .or(create.then_some(60))?;
        let end = named.unwrap_or((start + minutes) % 1440);
        if self.other_length || self.times.iter().any(|said| means(*said, end)) {
            return None;
        }
        let show = |time: u32| format!("{:02}:{:02}", time / 60, time % 60);
        let said = if let Some((_, until)) =
            self.spans.iter().find(|(from, _)| means(*from, start))
            && self.lengths.is_empty()
        {
            // "7:30 to 9:00" in the evening ends in the evening.
            let later = !until.1 && until.0 < start && until.0 + 720 > start;
            show(until.0 + if later { 720 } else { 0 })
        } else if !self.lengths.is_empty() && !self.lengths.contains(&minutes) {
            let all: Vec<_> = self.lengths.iter().map(u32::to_string).collect();
            format!("a length of {} minutes", all.join(" or "))
        } else {
            return None;
        };
        Some(format!(
            "this event would end at {}, after {minutes} minutes, but what was given is {said}",
            show(end)
        ))
    }

    /// "45 minutes", "an hour", "half an hour" and "1 hour 30 minutes".
    fn lengths(&mut self, words: &[String]) {
        let mut last: Option<usize> = None;
        for (at, word) in words.iter().enumerate() {
            let Some(unit) =
                crate::local_desktop::duration_unit(word).and_then(|unit| u32::try_from(unit).ok())
            else {
                continue;
            };
            let back = |steps: usize| at.checked_sub(steps).map_or("", |at| words[at].as_str());
            let amount = match back(1) {
                "a" | "an" | "one" => Some(1),
                "two" => Some(2),
                "three" => Some(3),
                "ten" => Some(10),
                "fifteen" => Some(15),
                "twenty" => Some(20),
                "thirty" => Some(30),
                "forty" => Some(40),
                "fifty" => Some(50),
                count => number(count),
            };
            // "0800 hours" is a time.
            if number(back(1)).is_some_and(|count| back(1).starts_with('0') || count > 600) {
                continue;
            }
            let half_after = words
                .get(at + 1..at + 4)
                .is_some_and(|next| *next == ["and", "a", "half"]);
            let seconds = match amount {
                Some(1) if back(2) == "half" => Some(unit / 2),
                Some(count) if half_after => Some(count.saturating_mul(unit) + unit / 2),
                Some(count) => Some(count.saturating_mul(unit)),
                None => None,
            };
            let Some(minutes) = seconds.filter(|seconds| seconds % 60 == 0).map(|s| s / 60) else {
                self.other_length = true;
                continue;
            };
            let continues = last.is_some_and(|last| at - last == 2 || (at - last == 3 && back(2) == "and"));
            match self.lengths.last_mut() {
                Some(whole) if continues => *whole += minutes,
                _ => self.lengths.push(minutes),
            }
            last = Some(at);
        }
    }
}

fn day_parts(text: &str) -> Option<Day> {
    let mut parts = text.split('-').map(number);
    Some((Some(parts.next()??), parts.next()??, parts.next()??))
}

/// Whether the text is English, the only language whose dates are understood here.
fn english(text: &str) -> bool {
    text.is_ascii() || !text.chars().any(|c| c.is_alphabetic() && !c.is_ascii())
}

fn speaks_english(text: &str) -> bool {
    english(text)
        && words(text).iter().any(|word| {
            matches!(
                word.as_str(),
                "the"
                    | "my"
                    | "please"
                    | "add"
                    | "put"
                    | "with"
                    | "that"
                    | "this"
                    | "from"
                    | "and"
                    | "it"
                    | "of"
                    | "move"
                    | "book"
                    | "schedule"
                    | "create"
                    | "make"
                    | "called"
                    | "on"
                    | "at"
            )
        })
}

/// "from my history-plan file" and "from the safety note".
fn names_source(text: &str) -> bool {
    let words = words(text);
    words.iter().enumerate().any(|(at, word)| {
        word == "from"
            && words[at + 1..].iter().take(5).any(|word| {
                matches!(word.as_str(), "file" | "note" | "mail" | "email" | "message")
                    || [".txt", ".md", ".csv"].iter().any(|end| word.ends_with(end))
            })
    })
}

/// An answer such as "19:00 to 20:30." says nothing about the language.
fn only_times(text: &str) -> bool {
    words(text).iter().all(|word| {
        word.starts_with(|c: char| c.is_ascii_digit())
            || matches!(word.as_str(), "from" | "to" | "until" | "till" | "am" | "pm" | "and")
    })
}

/// The words that can be an address. An address can hold most signs before the "@", so
/// `o'neil@example.org` is never read as `neil@example.org`.
fn addresses(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for word in text.split(|c: char| c.is_whitespace() || "<>()[]\\,;:\"“”‘".contains(c)) {
        let word = word.replace('’', "'");
        // "to=ana@example.org" and "sam/ana@example.org" hold one too.
        for word in [word.as_str()]
            .into_iter()
            .chain(word.split(['/', '=', '|']))
        {
            found.push(
                word.trim_matches(|c: char| !c.is_alphanumeric() && c != '@')
                    .to_owned(),
            );
        }
    }
    found.dedup();
    found
}

/// Everything said by the person and read by the tools so far.
pub(crate) struct Known {
    person: Vec<String>,
    read: Vec<String>,
    /// A picture or a document can hold values that no text shows.
    unseen: bool,
}

impl Known {
    pub(crate) fn from(messages: &[Value]) -> Self {
        let mut known = Self {
            person: vec![],
            read: vec![],
            unseen: false,
        };
        for message in messages {
            let content = message["content"].as_str().unwrap_or_default();
            match message["role"].as_str() {
                Some("user") => {
                    known.unseen |=
                        !message["attachments"].is_null() || message["content"].is_array();
                    known.person.push(content.to_owned());
                }
                // A refusal repeats the refused value.
                Some("tool") if !content.contains("\"ok\":false") => {
                    known.unseen |= content.contains("\"truncated\":true");
                    known.read.push(content.to_owned());
                }
                _ => {}
            }
        }
        known
    }

    fn said(&self) -> Option<Said> {
        let spoken = self.person.iter().rev().find(|text| !only_times(text));
        if self.unseen || !spoken.is_some_and(|text| speaks_english(text)) {
            return None;
        }
        let mut said = Said::default();
        for text in &self.person {
            said.read(text, true);
        }
        for text in &self.read {
            said.read(text, false);
        }
        Some(said)
    }

    /// What is wrong with the date and start of a calendar call.
    fn event(&self, arguments: &Value, again: bool, create: bool) -> Option<String> {
        let said = self.said()?;
        let mut wrong = Vec::new();
        let mut given = false;
        if let Some(text) = arguments["date"].as_str()
            && let Some((year, month, day)) = day_parts(text)
            && !said.other_day
        {
            let known = said
                .days
                .iter()
                .any(|(y, m, d)| (*m, *d) == (month, day) && (y.is_none() || *y == year));
            let mut own = Said::default();
            for text in &self.person {
                own.read(text, true);
            }
            // A time without a date usually means today or tomorrow, unless the rest is written
            // in a file or mail that the request names.
            let implied = own.days.is_empty()
                && (!own.times.is_empty() || own.other_time)
                && !self.person.iter().any(|text| names_source(text));
            if !known && !implied {
                let mut found: Vec<_> = said
                    .days
                    .iter()
                    .filter(|(_, month, day)| (1..=12).contains(month) && (1..=31).contains(day))
                    .map(|(year, month, day)| {
                        let name = MONTHS[*month as usize - 1];
                        let name = format!("{day} {}{}", name[..1].to_uppercase(), &name[1..]);
                        year.map_or(name.clone(), |year| format!("{name} {year}"))
                    })
                    .collect();
                found.dedup();
                found.truncate(5);
                wrong.push(if found.is_empty() {
                    "neither the request nor anything read gives a date".to_owned()
                } else {
                    format!(
                        "the date in this call is not one that was given. Dates found: {}",
                        found.join(", ")
                    )
                });
                given |= !found.is_empty();
            }
        }
        if let Some((start, _)) = arguments["start"]
            .as_str()
            .and_then(|text| clock(text, None))
            && !said.other_time
            && !said.times.iter().any(|time| means(*time, start))
        {
            let mut found: Vec<_> = said
                .times
                .iter()
                .map(|(time, _)| format!("{:02}:{:02}", time / 60, time % 60))
                .collect();
            found.dedup();
            found.truncate(5);
            given |= !found.is_empty();
            wrong.push(if found.is_empty() {
                "neither the request nor anything read gives a time".to_owned()
            } else {
                format!(
                    "the start in this call is not a time that was given. Times found: {}",
                    found.join(", ")
                )
            });
        }
        if !again
            && wrong.is_empty()
            && let Some(told) = said.length(arguments, create)
        {
            wrong.push(told);
            given = true;
        }
        (!wrong.is_empty()).then(|| {
            format!(
                "{NOT_DONE}{}. {}",
                wrong.join("; "),
                if given {
                    "Send the call again with the one that is meant, or ask the user."
                } else {
                    "Look it up where the request points, or ask the user."
                }
            )
        })
    }

    /// The first recipient that nobody named.
    fn recipient(&self, arguments: &Value) -> Option<String> {
        if self.unseen {
            return None;
        }
        let squeeze = |text: &str| {
            text.to_lowercase()
                .replace('’', "'")
                .replace(" at ", "@")
                .replace(" dot ", ".")
                .replace(char::is_whitespace, "")
        };
        // As written, and with the words "at" and "dot" read as signs.
        let parts = |text: &str| {
            let text = text.to_lowercase();
            addresses(&format!(
                "{text} {}",
                text.replace(" at ", "@").replace(" dot ", ".")
            ))
        };
        let person = parts(&self.person.join("\n"));
        let read = parts(&self.read.join("\n").replace("\\n", " "));
        let asked = ["to", "cc"]
            .iter()
            .flat_map(|field| match &arguments[*field] {
                Value::Array(all) => all.iter().filter_map(Value::as_str).collect(),
                Value::String(one) => vec![one.as_str()],
                _ => vec![],
            });
        for address in asked {
            let bare = address
                .rsplit_once('<')
                .map_or(address, |(_, inner)| inner.trim_end_matches('>'));
            let Some((_, domain)) = bare.split_once('@') else {
                continue;
            };
            let bare = squeeze(bare);
            let bare = bare.trim_matches(|c: char| !c.is_alphanumeric());
            // The person can also give the domain apart from the name.
            let domain = squeeze(domain);
            if person.iter().chain(&read).any(|known| known == bare)
                || person
                    .iter()
                    .any(|word| word.trim_start_matches('@') == domain)
            {
                continue;
            }
            let mut found: Vec<_> = self
                .person
                .iter()
                .chain(&self.read)
                .flat_map(|text| addresses(text))
                .filter(|word| {
                    word.split_once('@')
                        .is_some_and(|(name, host)| !name.is_empty() && host.contains('.'))
                })
                .collect();
            found.dedup();
            found.truncate(5);
            let found = if found.is_empty() {
                String::new()
            } else {
                format!(" Addresses found: {}.", found.join(", "))
            };
            return Some(format!(
                "{NOT_DONE}the address {address} was neither given nor read.{found} Look the person up in Mail, or ask the user for the address."
            ));
        }
        None
    }

    /// The event with this number, as the last lookup showed it.
    fn event_by_id(&self, id: &Value) -> Option<(String, String)> {
        fn find(value: &Value, id: &Value) -> Option<(String, String)> {
            match value {
                Value::Array(all) => all.iter().find_map(|value| find(value, id)),
                Value::Object(fields) if fields.get("event_id") == Some(id) => Some((
                    fields.get("title")?.as_str()?.to_owned(),
                    fields
                        .get("date")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                )),
                Value::Object(fields) => fields.values().find_map(|value| find(value, id)),
                _ => None,
            }
        }
        self.read.iter().rev().find_map(|text| {
            (!id.is_null())
                .then(|| find(&serde_json::from_str(text).ok()?, id))
                .flatten()
        })
    }

    /// The event a call names by title or number.
    fn named_event(&self, arguments: &Value) -> Option<(String, String)> {
        if let Some(title) = arguments["match_title"].as_str() {
            let date = arguments["match_date"].as_str().unwrap_or_default();
            return Some((title.to_owned(), date.to_owned()));
        }
        self.event_by_id(&arguments["event_id"])
    }

    /// Another event than the request names: they share a word, and the words beside it
    /// differ, as in a request about a book circle and an event called "Book club".
    fn other_event(&self, arguments: &Value) -> Option<String> {
        let request = self.person.last().filter(|text| speaks_english(text))?;
        let (title, date) = self.named_event(arguments)?;
        let title_words = words(&title);
        let plain = |word: &str| {
            word.len() < 3
                || word.contains(|c: char| c.is_ascii_digit())
                || month(word).is_some()
                || word.ends_with("day")
                || matches!(
                    word,
                    "appointment"
                        | "meeting"
                        | "event"
                        | "session"
                        | "class"
                        | "lesson"
                        | "slot"
                        | "visit"
                        | "call"
                        | "thing"
                        | "one"
                        | "entry"
                        | "booking"
                        | "time"
                        | "the"
                        | "and"
                        | "for"
                        | "with"
                        | "from"
                        | "into"
                        | "please"
                        | "back"
                        | "forward"
                        | "until"
                        | "till"
                        | "today"
                        | "tomorrow"
                        | "tonight"
                        | "next"
                        | "this"
                        | "that"
                        | "later"
                        | "earlier"
                        | "should"
                        | "starts"
                        | "start"
                        | "off"
                        | "has"
                        | "was"
                        | "will"
                        | "can"
                        | "out"
                        | "calendar"
                        | "instead"
                        | "over"
                        | "down"
                        | "again"
                        | "now"
                        | "because"
                        | "but"
                        | "when"
                        | "after"
                        | "before"
                        | "date"
                        | "completely"
                        | "entirely"
                        | "altogether"
                )
        };
        let like = |a: &str, b: &str| {
            let stem = |word: &str| word.trim_end_matches("'s").trim_end_matches('s').to_owned();
            stem(a) == stem(b)
        };
        let request_words = words(request);
        let in_request = |word: &str| request_words.iter().any(|known| like(known, word));
        if title_words
            .iter()
            .all(|word| plain(word) || in_request(word))
        {
            return None;
        }
        let wanted = request_words.windows(2).find(|pair| {
            title_words
                .iter()
                .any(|word| !plain(word) && like(word, &pair[0]))
                && !plain(&pair[1])
                && !title_words.iter().any(|word| like(word, &pair[1]))
        })?;
        let on = if date.is_empty() {
            String::new()
        } else {
            format!(" on {date}")
        };
        Some(format!(
            "{NOT_DONE}this would change \"{title}\"{on}, but the request says \"{}\". If they are the same event, send the same call again. If not, list the events of other dates or ask the user.",
            wanted.join(" ")
        ))
    }

    /// Why a call must not run as it is. `again` is set when the same call was already
    /// answered with the name of the event it changes.
    pub(crate) fn objection(&self, call: &(String, Value), again: bool) -> Option<String> {
        if matches!(
            call.0.as_str(),
            "calendar_update_event" | "calendar_delete_event"
        ) && let Some(named) = call.1["match_title"].as_str()
            && let Some((title, date)) = self.event_by_id(&call.1["event_id"])
            && words(&title) != words(named)
        {
            return Some(format!(
                "{NOT_DONE}event_id {} is \"{title}\" on {date}, but match_title says \"{named}\". Give only the event that is meant.",
                call.1["event_id"]
            ));
        }
        match call.0.as_str() {
            "calendar_create_event" => self.event(&call.1, again, true),
            "calendar_update_event" => (!again)
                .then(|| self.other_event(&call.1))
                .flatten()
                .or_else(|| self.event(&call.1, again, false)),
            "calendar_delete_event" if !again => self.other_event(&call.1),
            "mail_prepare_send" => self.recipient(&call.1),
            _ => None,
        }
    }
}

/// Lets the model give a timer's length in parts; the tools take seconds.
pub(crate) fn timer_parts(schema: &mut Value) {
    let function = &mut schema["function"];
    if !matches!(
        function["name"].as_str(),
        Some("start_timer" | "clock_start_timer")
    ) {
        return;
    }
    for (part, text) in [
        ("hours", "Whole hours, added to minutes and seconds"),
        ("minutes", "Whole minutes"),
        ("seconds", "Seconds"),
    ] {
        function["parameters"]["properties"][part] =
            serde_json::json!({"type": "integer", "description": text});
    }
    if let Some(parameters) = function["parameters"].as_object_mut() {
        parameters.remove("required");
    }
}

pub(crate) fn timer_seconds(arguments: &mut Map<String, Value>) {
    let mut total = 0.0;
    let mut given = false;
    for (part, factor) in [("hours", 3600.0), ("minutes", 60.0), ("seconds", 1.0)] {
        match arguments.remove(part) {
            None | Some(Value::Null) => {}
            Some(value) => {
                let Some(value) = value
                    .as_f64()
                    .or_else(|| value.as_str()?.trim().parse().ok())
                else {
                    return;
                };
                given = true;
                total += value * factor;
            }
        }
    }
    if given && (1.0..=86400.0).contains(&total) {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "Checked range."
        )]
        arguments.insert("seconds".into(), serde_json::json!(total.round() as u64));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn known(person: &str, read: &str) -> Known {
        Known::from(&[
            json!({"role": "user", "content": person}),
            json!({"role": "tool", "content": json!({"ok": true, "result": {"text": read}}).to_string()}),
        ])
    }

    #[test]
    fn the_end_and_length_that_were_said_are_checked() {
        let call = |person: &str, arguments: Value| {
            let call = ("calendar_create_event".to_owned(), arguments);
            known(person, "").objection(&call, false)
        };
        let event = |start: &str, more: (&str, Value)| {
            json!({"title": "Choir", "date": "2027-01-09", "start": start, more.0: more.1})
        };
        let span = "Add Choir on 9 January 2027 from 19:00 to 20:30.";
        let long = "Add Choir on 9 January 2027 at 19:00 for 1 hour and 30 minutes.";
        for (person, more, stopped) in [
            (span, ("end", json!("20:30")), false),
            (span, ("duration_minutes", json!(90)), false),
            (span, ("end", json!("21:00")), true),
            (span, ("location", json!("Hall")), true),
            (long, ("end", json!("20:30")), false),
            (long, ("duration_minutes", json!(60)), true),
            ("Add Choir on 9 January 2027 at 7:00pm-8:30pm", ("end", json!("20:30")), false),
            ("Add Choir on 9 January 2027 at 19:00.", ("end", json!("21:00")), false),
        ] {
            let told = call(person, event("19:00", more.clone()));
            assert_eq!(told.is_some(), stopped, "{person} {more:?} {told:?}");
        }
        let moved = (
            "calendar_update_event".to_owned(),
            json!({"event_id": 4, "date": "2027-01-11", "start": "15:00"}),
        );
        let request = "Move Yoga from Saturday 9 January 2027 to Monday at 3pm";
        assert_eq!(known(request, "").objection(&moved, false), None);
    }

    #[test]
    fn only_values_that_nobody_gave_are_stopped() {
        let note = "Swimming\n5 June 2027\n08:40 to 09:10";
        let stops = |person: &str, read: &str, date: &str, start: &str| {
            let call = (
                "calendar_create_event".to_owned(),
                json!({"title": "x", "date": date, "start": start}),
            );
            known(person, read).objection(&call, false)
        };
        let told = stops(
            "put the swimming in swimming.txt on the calendar",
            note,
            "2026-12-31",
            "09:00",
        )
        .unwrap();
        assert!(
            told.contains("5 June 2027") && told.contains("08:40"),
            "{told}"
        );
        assert!(
            stops(
                "Add my dentist appointment to the calendar.",
                "",
                "2026-12-31",
                "09:00"
            )
            .is_some()
        );
        for (person, read, date, start) in [
            (
                "put the swimming in swimming.txt on the calendar",
                note,
                "2027-06-05",
                "08:40",
            ),
            (
                "add lunch with Sam tomorrow at noon",
                "",
                "2027-01-01",
                "12:00",
            ),
            (
                "add yoga next Friday, half past four",
                "",
                "2027-01-08",
                "16:30",
            ),
            (
                "add the review on 9-11 March at 7pm",
                "",
                "2027-03-10",
                "19:00",
            ),
            (
                "add the review on March 9th at 7",
                "",
                "2027-03-09",
                "19:00",
            ),
            ("add the review on 9/3 at 7:30", "", "2027-03-09", "19:30"),
            ("add lunch with Sam at 1pm", "", "2026-12-31", "13:00"),
            (
                "put the class on the same time as the old one",
                note,
                "2027-06-12",
                "08:40",
            ),
            (
                "add the walk two hours after the swimming",
                note,
                "2027-06-05",
                "11:10",
            ),
            (
                "Trag bitte den Zahnarzt morgen um neun ein",
                "",
                "2027-01-01",
                "09:00",
            ),
        ] {
            assert_eq!(stops(person, read, date, start), None, "{person}");
        }
        for (said, start) in [
            ("tomorrow at 1730", "17:30"),
            ("in 45 minutes", "10:27"),
            ("in an hour", "10:42"),
            ("in half an hour", "10:12"),
            ("at half past four", "16:30"),
            ("at quarter to nine", "08:45"),
            ("at ten to six", "17:50"),
            ("tomorrow six thirty", "18:30"),
            ("around 8ish", "20:00"),
            ("at 7p", "19:00"),
            ("at 17h", "17:00"),
            ("at 0800 hours", "08:00"),
            ("on tues at noon", "12:00"),
            ("the day after my trip, first thing", "08:00"),
            ("on the 3rd, seven sharp", "19:00"),
            ("straight after work", "17:30"),
        ] {
            let request = format!("please add the yoga {said}");
            assert_eq!(stops(&request, "", "2027-01-05", start), None, "{said}");
        }
        for said in ["schedule the plumber thing", "add the school play"] {
            assert!(stops(said, "", "2027-01-05", "09:00").is_some(), "{said}");
        }
        assert_eq!(
            stops(
                "put the meeting from the note on the calendar",
                "Meeting on 5 June 2027 at half past four.",
                "2027-06-05",
                "16:30"
            ),
            None
        );
        let answered = Known::from(&[
            json!({"role": "user", "content": "Make an appointment called Yoga on 9 February 2027."}),
            json!({"role": "user", "content": "19:00 to 20:30."}),
        ]);
        for (said, right, wrong) in [
            ("add the walk on Saturday 9 January 2027 at 10:00", "2027-01-09", "2027-01-02"),
            ("put the coffee morning on 9 January 2027 at 10:00", "2027-01-09", "2027-01-02"),
            ("please add it after all: 9 January 2027 at 10:00", "2027-01-09", "2027-01-02"),
            ("move the walk from Saturday 9 January to Monday at 10:00", "2027-01-11", ""),
            ("add the walk the day after Saturday 9 January at 10:00", "2027-01-10", ""),
        ] {
            assert_eq!(stops(said, "", right, "10:00"), None, "{said}");
            assert!(wrong.is_empty() || stops(said, "", wrong, "10:00").is_some(), "{said}");
        }
        let plan = "put the study session from my history-plan file on my calendar at 3 pm";
        assert!(stops(plan, "", "2026-12-31", "15:00").is_some());
        let seen = "Study session on 8 April 2027 until 16:00.";
        assert_eq!(stops(plan, seen, "2027-04-08", "15:00"), None);
        for (start, stopped) in [("09:00", true), ("19:00", false)] {
            let call = json!({"title": "Yoga", "date": "2027-02-09", "start": start, "end": "20:30"});
            let call = ("calendar_create_event".to_owned(), call);
            assert_eq!(answered.objection(&call, false).is_some(), stopped, "{start}");
        }
        // The day is known, so a wrong one is still noticed beside a time in figures.
        assert!(
            stops(
                "add the yoga on 5 June 2027 at 1730",
                "",
                "2027-06-05",
                "09:00"
            )
            .is_some()
        );
        let mail = |person: &str, read: &str, to: &str| {
            known(person, read).objection(
                &("mail_prepare_send".to_owned(), json!({"to": [to]})),
                false,
            )
        };
        assert!(
            mail(
                "write to the treasurer",
                "Yara <yara.moss@example.invalid>",
                "treasurer@example.com"
            )
            .unwrap()
            .contains("yara.moss@example.invalid")
        );
        assert_eq!(
            mail(
                "reply to Yara",
                "Yara <yara.moss@example.invalid>",
                "Yara Moss <Yara.Moss@example.invalid>"
            ),
            None
        );
        assert_eq!(
            mail("write to lina at example dot com", "", "lina@example.com"),
            None
        );
        assert_eq!(
            mail("write to bob at bob@example.org", "", "bob@example.org"),
            None
        );
        for (said, to) in [
            ("Email o'neil@example.org", "o'neil@example.org"),
            ("Email o’neil@example.org.", "o'neil@example.org"),
            ("Email jörg+a_b%c@example.org", "jörg+a_b%c@example.org"),
            ("Email (_ana@example.org)", "_ana@example.org"),
        ] {
            assert_eq!(mail(said, "", to), None, "{said}");
        }
        assert!(mail("Email o'neil@example.org", "", "neil@example.org").is_some());
        assert!(mail("write to ana@example.org and bob", "", "bob@example.org").is_some());

        let change = |person: &str, title: &str| {
            known(person, "").objection(
                &(
                    "calendar_delete_event".to_owned(),
                    json!({"match_title": title}),
                ),
                false,
            )
        };
        assert!(change("the book circle on 9 march should go", "Book club").is_some());
        assert_eq!(
            change("cancel my dentist thing", "Dentist appointment"),
            None
        );
        assert_eq!(change("cancel the book club meeting", "Book club"), None);

        let mut parts = json!({"hours": 1, "minutes": 20})
            .as_object()
            .unwrap()
            .clone();
        timer_seconds(&mut parts);
        assert_eq!(parts, json!({"seconds": 4800}).as_object().unwrap().clone());
    }
}
