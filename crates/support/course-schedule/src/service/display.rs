//! Read optional display text only after the scheduler has accepted the whole
//! response. A bad label must not change whether a course can be scheduled.
use core::fmt;
use heapless::{String, Vec};
use serde::{
    Deserialize, Deserializer,
    de::{IgnoredAny, MapAccess, SeqAccess, Visitor},
};

pub(super) struct Labels {
    pub(super) course: String<96, u8>,
    pub(super) teacher: String<48, u8>,
}

impl Labels {
    pub(super) const fn new() -> Self {
        Self {
            course: String::new(),
            teacher: String::new(),
        }
    }
}

#[derive(Deserialize)]
struct Metadata<'a, const N: usize> {
    #[serde(borrow)]
    result: Vec<Row<'a>, N>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row<'a> {
    #[serde(default, borrow)]
    course_name: Text<'a>,
    #[serde(default, borrow)]
    teacher_name: Text<'a>,
}

// serde-json-core 0.5 returns borrowed, still-escaped strings. Its
// deserialize_ignored_any also lets us skip non-string values per field.
#[derive(Default)]
struct Text<'a>(&'a str);

impl<'de: 'a, 'a> Deserialize<'de> for Text<'a> {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        struct OptionalText;
        impl<'de> Visitor<'de> for OptionalText {
            type Value = Text<'de>;

            fn expecting(&self, fmt: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt.write_str("optional display text")
            }

            fn visit_borrowed_str<E>(self, text: &'de str) -> Result<Self::Value, E> {
                Ok(Text(text))
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(Text::default())
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                IgnoredAny.visit_map(map)?;
                Ok(Text::default())
            }

            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
                IgnoredAny.visit_seq(seq)?;
                Ok(Text::default())
            }
        }
        de.deserialize_ignored_any(OptionalText)
    }
}

fn hex(chars: &mut core::str::Chars<'_>) -> Option<u32> {
    let mut n = 0;
    for _ in 0..4 {
        n = (n << 4) | chars.next()?.to_digit(16)?;
    }
    Some(n)
}

fn escape(chars: &mut core::str::Chars<'_>) -> Option<char> {
    match chars.next()? {
        ch @ ('"' | '\\' | '/') => Some(ch),
        'b' | 'f' | 'n' | 'r' | 't' => Some(' '),
        'u' => {
            let first = hex(chars)?;
            if !(0xd800..=0xdbff).contains(&first) {
                return char::from_u32(first);
            }
            if chars.next()? != '\\' || chars.next()? != 'u' {
                return None;
            }
            let last = hex(chars)?;
            if !(0xdc00..=0xdfff).contains(&last) {
                return None;
            }
            char::from_u32(0x10000 + ((first - 0xd800) << 10) + (last - 0xdc00))
        }
        _ => None,
    }
}

fn copy<const N: usize>(out: &mut String<N, u8>, raw: &str) {
    let mut chars = raw.chars();
    while let Some(mut ch) = chars.next() {
        if ch == '\\' {
            let Some(decoded) = escape(&mut chars) else {
                out.clear();
                break;
            };
            ch = decoded;
        }
        if ch.is_control() {
            ch = ' ';
        }
        if out.push(ch).is_err() {
            break;
        }
    }
}

pub(super) fn replace<const N: usize>(labels: &mut [Labels; N], body: &[u8]) {
    // Scheduler::merge replaces the entries in wire order. Clear stale names
    // even for an empty day or an ambiguous response with duplicate labels.
    for item in &mut *labels {
        item.course.clear();
        item.teacher.clear();
    }
    if let Ok(meta) = crate::response::decode::<Metadata<'_, N>>(body) {
        for (item, row) in labels.iter_mut().zip(meta.result) {
            copy(&mut item.course, row.course_name.0);
            copy(&mut item.teacher, row.teacher_name.0);
        }
    }
}
