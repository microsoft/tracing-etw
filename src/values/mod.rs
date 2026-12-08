pub(crate) mod event_values;
pub(crate) mod span_values;

extern crate alloc;
use alloc::{boxed::Box, string::String};
use core::fmt;

/// Inline capacity for formatting field values without a heap allocation.
pub(crate) const FORMAT_INLINE_CAPACITY: usize = 512;

/// Maximum UTF-8 byte length stored inline in [`SpanStr`] without heap allocation.
/// Chosen so `ValueTypes` fits in 24 bytes on 64-bit targets.
pub(crate) const INLINE_STR_CAPACITY: usize = 22;

/// A string builder that formats into inline storage and spills to the heap
/// only when the output exceeds `N` bytes.
pub(crate) struct FormatBuffer<const N: usize> {
    inline: [u8; N],
    len: usize,
    spilled: Option<String>,
}

impl<const N: usize> FormatBuffer<N> {
    #[inline]
    pub(crate) const fn new() -> Self {
        Self {
            inline: [0; N],
            len: 0,
            spilled: None,
        }
    }

    #[cfg(any(windows, target_os = "linux", test))]
    #[inline]
    pub(crate) const fn from_inline_ascii(inline: [u8; N], len: usize) -> Self {
        Self {
            inline,
            len,
            spilled: None,
        }
    }

    #[inline]
    pub(crate) fn as_str(&self) -> &str {
        match &self.spilled {
            Some(spilled) => spilled,
            // The inline prefix is built only from whole `&str` / ASCII values.
            None => core::str::from_utf8(&self.inline[..self.len])
                .expect("Inline format buffer holds valid UTF-8"),
        }
    }

    /// Converts to a [`SpanStr`], keeping strings up to [`INLINE_STR_CAPACITY`]
    /// inline and otherwise using a single exact-sized heap allocation.
    #[inline]
    pub(crate) fn into_span_str(self) -> SpanStr {
        match self.spilled {
            Some(spilled) => SpanStr::Owned(spilled.into_boxed_str()),
            None => SpanStr::from_str(self.as_str()),
        }
    }
}

impl<const N: usize> fmt::Write for FormatBuffer<N> {
    #[inline]
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if let Some(spilled) = &mut self.spilled {
            spilled.push_str(s);
        } else if s.len() <= N - self.len {
            let end = self.len + s.len();
            self.inline[self.len..end].copy_from_slice(s.as_bytes());
            self.len = end;
        } else {
            let mut spilled = String::with_capacity((self.len + s.len()).max(2 * N));
            spilled.push_str(self.as_str());
            spilled.push_str(s);
            self.spilled = Some(spilled);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::fmt::Write;

    #[test]
    fn format_buffer_spills_without_losing_inline_contents() {
        let (greek, f, ghij) = ("αβγ", "f", "ghij");
        let mut buffer = FormatBuffer::<8>::new();
        write!(buffer, "{greek}").unwrap();
        assert_eq!(buffer.as_str(), "αβγ");
        buffer.write_str("de").unwrap();
        assert_eq!(buffer.as_str(), "αβγde");
        assert!(buffer.spilled.is_none());
        write!(buffer, "{f}{ghij}").unwrap();
        assert_eq!(buffer.as_str(), "αβγdefghij");
        assert!(buffer.spilled.is_some());
        assert_eq!(buffer.into_span_str().as_str(), "αβγdefghij");

        let mut inline = FormatBuffer::<8>::new();
        write!(inline, "{:?}", 7u8).unwrap();
        let span_str = inline.into_span_str();
        assert!(matches!(span_str, SpanStr::Inline(_)));
        assert_eq!(span_str.as_str(), "7");

        let long = "0123456789abcdefghijklm";
        assert_eq!(long.len(), INLINE_STR_CAPACITY + 1);
        let spilled_str = SpanStr::from_str(long);
        assert!(matches!(spilled_str, SpanStr::Owned(_)));
        assert_eq!(spilled_str.as_str(), long);
    }
}

#[doc(hidden)]
#[derive(Clone)]
pub struct InlineStr {
    len: u8,
    bytes: [u8; INLINE_STR_CAPACITY],
}

impl InlineStr {
    #[inline]
    pub(crate) fn try_new(s: &str) -> Option<Self> {
        if s.len() > INLINE_STR_CAPACITY {
            return None;
        }
        let mut bytes = [0u8; INLINE_STR_CAPACITY];
        bytes[..s.len()].copy_from_slice(s.as_bytes());
        Some(Self {
            len: s.len() as u8,
            bytes,
        })
    }

    #[inline]
    pub(crate) fn as_str(&self) -> &str {
        // SAFETY: `bytes[..len]` is only ever populated from valid UTF-8 `&str` bytes
        // with `len as usize <= INLINE_STR_CAPACITY`.
        unsafe { core::str::from_utf8_unchecked(&self.bytes[..self.len as usize]) }
    }
}

#[doc(hidden)]
#[derive(Clone)]
pub enum SpanStr {
    Borrowed(&'static str),
    Inline(InlineStr),
    Owned(Box<str>),
}

impl SpanStr {
    #[inline]
    pub(crate) fn from_str(s: &str) -> Self {
        match InlineStr::try_new(s) {
            Some(inline) => Self::Inline(inline),
            None => Self::Owned(Box::from(s)),
        }
    }

    #[inline]
    pub(crate) fn as_str(&self) -> &str {
        match self {
            Self::Borrowed(s) => s,
            Self::Inline(s) => s.as_str(),
            Self::Owned(s) => s,
        }
    }
}

impl AsRef<str> for SpanStr {
    #[inline]
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl core::ops::Deref for SpanStr {
    type Target = str;

    #[inline]
    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl PartialEq<str> for SpanStr {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for SpanStr {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

#[allow(non_camel_case_types, dead_code)]
#[derive(Default, Clone)]
#[doc(hidden)]
pub enum ValueTypes {
    #[default]
    None,
    v_u64(u64),
    v_i64(i64),
    v_u128([u8; 16]),
    v_i128([u8; 16]),
    v_f64(f64),
    v_bool(bool),
    v_str(SpanStr),
    v_char(char),
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(core::mem::size_of::<ValueTypes>() == 24);

impl From<u64> for ValueTypes {
    fn from(value: u64) -> Self {
        ValueTypes::v_u64(value)
    }
}

impl From<i64> for ValueTypes {
    fn from(value: i64) -> Self {
        ValueTypes::v_i64(value)
    }
}

impl From<u128> for ValueTypes {
    fn from(value: u128) -> Self {
        ValueTypes::v_u128(value.to_le_bytes())
    }
}

impl From<i128> for ValueTypes {
    fn from(value: i128) -> Self {
        ValueTypes::v_i128(value.to_le_bytes())
    }
}

impl From<f64> for ValueTypes {
    fn from(value: f64) -> Self {
        ValueTypes::v_f64(value)
    }
}

impl From<bool> for ValueTypes {
    fn from(value: bool) -> Self {
        ValueTypes::v_bool(value)
    }
}

impl From<&'static str> for ValueTypes {
    fn from(value: &'static str) -> Self {
        ValueTypes::v_str(SpanStr::Borrowed(value))
    }
}

impl From<String> for ValueTypes {
    fn from(value: String) -> Self {
        match InlineStr::try_new(&value) {
            Some(inline) => ValueTypes::v_str(SpanStr::Inline(inline)),
            None => ValueTypes::v_str(SpanStr::Owned(value.into_boxed_str())),
        }
    }
}

impl From<char> for ValueTypes {
    fn from(value: char) -> Self {
        ValueTypes::v_char(value)
    }
}

#[allow(dead_code)]
pub(crate) struct FieldAndValue<'a> {
    #[allow(dead_code)]
    pub(crate) field_name: &'static str,
    #[allow(dead_code)]
    pub(crate) value: &'a ValueTypes,
}
