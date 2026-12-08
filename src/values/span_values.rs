use core::{fmt::Write, mem::MaybeUninit};
extern crate alloc;
use alloc::{boxed::Box, vec::Vec};

use tracing::field;

use crate::values::*;

/// Number of span fields stored inline inside a `SpanData` entry without a heap slice.
pub(crate) const INLINE_SPAN_FIELDS: usize = 4;
const LINEAR_LOOKUP_MAX: usize = 8;

#[doc(hidden)]
#[derive(Default)]
pub struct SpanField {
    pub(crate) field: &'static str,
    pub(crate) value: ValueTypes,
}

pub(crate) struct InlineFields {
    len: u8,
    fields: [MaybeUninit<SpanField>; INLINE_SPAN_FIELDS],
}

impl Default for InlineFields {
    #[inline]
    fn default() -> Self {
        Self::empty()
    }
}

impl InlineFields {
    #[inline]
    pub(crate) const fn empty() -> Self {
        Self {
            len: 0,
            fields: [const { MaybeUninit::uninit() }; INLINE_SPAN_FIELDS],
        }
    }

    #[inline]
    pub(crate) fn as_slice(&self) -> &[SpanField] {
        // SAFETY: `0..self.len` are always initialized `SpanField`s.
        unsafe {
            core::slice::from_raw_parts(self.fields.as_ptr().cast::<SpanField>(), self.len as usize)
        }
    }

    #[inline]
    fn as_mut_slice(&mut self) -> &mut [SpanField] {
        // SAFETY: `0..self.len` are always initialized and uniquely borrowed.
        unsafe {
            core::slice::from_raw_parts_mut(
                self.fields.as_mut_ptr().cast::<SpanField>(),
                self.len as usize,
            )
        }
    }

    #[inline]
    fn move_into(&mut self, dst: &mut Self) {
        dst.drop_initialized();
        let n = self.len as usize;
        if n > 0 {
            // SAFETY: `0..n` in `self` are initialized and `dst` was just cleared (`dst.len == 0`).
            // Setting `self.len = 0` transfers ownership of `0..n` to `dst` without double-drop.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    self.fields.as_ptr().cast::<SpanField>(),
                    dst.fields.as_mut_ptr().cast::<SpanField>(),
                    n,
                );
            }
            self.len = 0;
            dst.len = n as u8;
        }
    }

    #[inline]
    fn drop_initialized(&mut self) {
        let len = self.len as usize;
        if len > 0 {
            self.len = 0;
            // SAFETY: `0..len` were initialized; resetting `len = 0` first is unwind-safe.
            unsafe {
                core::ptr::drop_in_place(core::ptr::slice_from_raw_parts_mut(
                    self.fields.as_mut_ptr().cast::<SpanField>(),
                    len,
                ));
            }
        }
    }
}

impl Drop for InlineFields {
    #[inline]
    fn drop(&mut self) {
        self.drop_initialized();
    }
}

pub(crate) enum SpanFields {
    Empty,
    Inline(InlineFields),
    Heap {
        fields: Box<[SpanField]>,
        // Name-sorted field indices, populated only when `fields.len() > LINEAR_LOOKUP_MAX`.
        sorted: Box<[u16]>,
    },
}

// Holds only heap-backed allocations extracted from a recycled `SpanData` so
// they can be dropped outside the shard write lock without copying inline storage.
pub(crate) enum DeferredSpanFields {
    None,
    InlineOwned {
        _strings: [Option<Box<str>>; INLINE_SPAN_FIELDS],
    },
    Heap {
        _fields: Box<[SpanField]>,
        _sorted: Box<[u16]>,
    },
}

#[cold]
#[inline(never)]
fn extract_inline_owned(inline: &mut InlineFields) -> DeferredSpanFields {
    let mut owned: [Option<Box<str>>; INLINE_SPAN_FIELDS] = Default::default();
    for (dst, field) in owned.iter_mut().zip(inline.as_mut_slice().iter_mut()) {
        if let ValueTypes::v_str(SpanStr::Owned(s)) =
            core::mem::replace(&mut field.value, ValueTypes::None)
        {
            *dst = Some(s);
        }
    }
    inline.len = 0;
    DeferredSpanFields::InlineOwned { _strings: owned }
}

impl Default for SpanFields {
    #[inline]
    fn default() -> Self {
        Self::Empty
    }
}

impl SpanFields {
    #[cfg(test)]
    pub(crate) fn single_for_test(field: &'static str, value: ValueTypes) -> Self {
        let mut inline = InlineFields::empty();
        inline.fields[0].write(SpanField { field, value });
        inline.len = 1;
        Self::Inline(inline)
    }

    #[inline]
    pub(crate) fn from_metadata(metadata: &'static tracing_core::Metadata<'static>) -> Self {
        let field_set = metadata.fields();
        let n = field_set.len();
        if n == 0 {
            Self::Empty
        } else if n <= INLINE_SPAN_FIELDS {
            let mut inline = InlineFields::empty();
            for (slot, field) in inline.fields.iter_mut().zip(field_set.iter()) {
                slot.write(SpanField {
                    field: field.name(),
                    value: ValueTypes::None,
                });
            }
            inline.len = n as u8;
            Self::Inline(inline)
        } else {
            let fields: Box<[SpanField]> = field_set
                .iter()
                .map(|field| SpanField {
                    field: field.name(),
                    value: ValueTypes::None,
                })
                .collect();
            let sorted = if n <= LINEAR_LOOKUP_MAX {
                Box::default()
            } else {
                assert!(n <= u16::MAX as usize, "Span exceeds maximum field count");
                let mut indexes: Vec<u16> = (0..n as u16).collect();
                indexes.sort_unstable_by_key(|&idx| fields[idx as usize].field);
                indexes.into_boxed_slice()
            };
            Self::Heap { fields, sorted }
        }
    }

    // Moves only active fields into `dst`, avoiding copying uninitialized inline slack.
    #[inline]
    pub(crate) fn move_into(&mut self, dst: &mut Self) {
        match (self, dst) {
            (Self::Empty, Self::Empty) => {}
            (Self::Empty, Self::Inline(dst_inline)) => {
                dst_inline.drop_initialized();
            }
            (Self::Inline(src), Self::Inline(dst_inline)) => {
                src.move_into(dst_inline);
            }
            (src, dst) => {
                *dst = core::mem::take(src);
            }
        }
    }

    // Clears `self` for cache reuse, returning only heap allocations for deferred drop.
    #[inline]
    pub(crate) fn take_deferred(&mut self) -> DeferredSpanFields {
        match self {
            Self::Empty => DeferredSpanFields::None,
            Self::Inline(inline) => {
                if inline
                    .as_slice()
                    .iter()
                    .any(|f| matches!(f.value, ValueTypes::v_str(SpanStr::Owned(_))))
                {
                    return extract_inline_owned(inline);
                }
                // All active elements are trivial (no heap pointers), so resetting len = 0
                // logically drops them without copying 160 bytes out of the entry.
                inline.len = 0;
                DeferredSpanFields::None
            }
            Self::Heap { fields, sorted } => {
                let deferred = DeferredSpanFields::Heap {
                    _fields: core::mem::take(fields),
                    _sorted: core::mem::take(sorted),
                };
                *self = Self::Empty;
                deferred
            }
        }
    }

    #[inline]
    pub(crate) fn as_slice(&self) -> &[SpanField] {
        match self {
            Self::Empty => &[],
            Self::Inline(inline) => inline.as_slice(),
            Self::Heap { fields, .. } => fields,
        }
    }

    // Leaves the previous value in `value` so callers can drop it after unlocking.
    #[inline]
    pub(crate) fn update(&mut self, field_name: &'static str, value: &mut ValueTypes) {
        match self {
            Self::Empty => {}
            Self::Inline(inline) => {
                update_linear(inline.as_mut_slice(), field_name, value);
            }
            Self::Heap { fields, sorted } => {
                if sorted.is_empty() {
                    update_linear(fields, field_name, value);
                } else if let Ok(pos) =
                    sorted.binary_search_by_key(&field_name, |&idx| fields[idx as usize].field)
                {
                    let index = sorted[pos] as usize;
                    core::mem::swap(&mut fields[index].value, value);
                }
            }
        }
    }
}

impl core::ops::Deref for SpanFields {
    type Target = [SpanField];

    #[inline]
    fn deref(&self) -> &[SpanField] {
        self.as_slice()
    }
}

#[inline]
fn name_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && (core::ptr::eq(a.as_ptr(), b.as_ptr()) || a.as_bytes() == b.as_bytes())
}

#[inline]
fn update_linear(fields: &mut [SpanField], field_name: &'static str, value: &mut ValueTypes) {
    for f in fields.iter_mut() {
        if name_eq(f.field, field_name) {
            core::mem::swap(&mut f.value, value);
            return;
        }
    }
}

// Formats tracing values into an owned/inline representation for the caller.
pub(crate) struct SpanValueVisitor<F> {
    pub(crate) record: F,
}

impl<F: FnMut(&'static str, ValueTypes)> field::Visit for SpanValueVisitor<F> {
    fn record_debug(&mut self, field: &field::Field, value: &dyn core::fmt::Debug) {
        // Format on the stack, then keep short outputs inline or copy once into Box<str>.
        let mut string = FormatBuffer::<FORMAT_INLINE_CAPACITY>::new();
        if write!(string, "{:?}", value).is_err() {
            return;
        }

        (self.record)(field.name(), ValueTypes::v_str(string.into_span_str()));
    }

    fn record_f64(&mut self, field: &field::Field, value: f64) {
        (self.record)(field.name(), ValueTypes::v_f64(value));
    }

    fn record_i64(&mut self, field: &field::Field, value: i64) {
        (self.record)(field.name(), ValueTypes::v_i64(value));
    }

    fn record_u64(&mut self, field: &field::Field, value: u64) {
        (self.record)(field.name(), ValueTypes::v_u64(value));
    }

    fn record_i128(&mut self, field: &field::Field, value: i128) {
        (self.record)(field.name(), ValueTypes::from(value));
    }

    fn record_u128(&mut self, field: &field::Field, value: u128) {
        (self.record)(field.name(), ValueTypes::from(value));
    }

    fn record_bool(&mut self, field: &field::Field, value: bool) {
        (self.record)(field.name(), ValueTypes::v_bool(value));
    }

    fn record_str(&mut self, field: &field::Field, value: &str) {
        (self.record)(field.name(), ValueTypes::v_str(SpanStr::from_str(value)));
    }

    // record_error is intentionally not overridden. tracing-core declares it only
    // with its own `std` feature, which feature unification can enable regardless
    // of this crate's features. Its default records errors as Display strings.
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::values::event_values::{AddFieldAndValue, EventBuilderVisitorWrapper};
    use alloc::vec::Vec;
    use tracing::callsite::Callsite;

    #[derive(Debug)]
    struct TestError;

    impl core::fmt::Display for TestError {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            f.write_str("test error")
        }
    }

    impl core::error::Error for TestError {}

    struct Recorder(Vec<(&'static str, ValueTypes)>);

    impl AddFieldAndValue for &mut Recorder {
        fn add_field_value(&mut self, fv: &FieldAndValue) {
            self.0.push((fv.field_name, fv.value.clone()));
        }

        fn add_str_value(&mut self, field_name: &'static str, value: &str) {
            self.0
                .push((field_name, ValueTypes::v_str(SpanStr::from_str(value))));
        }
    }

    fn assert_error_string(recorded: &[(&'static str, ValueTypes)]) {
        assert!(matches!(
            recorded,
            [("error", ValueTypes::v_str(value))] if value == "test error"
        ));
    }

    #[test]
    fn span_and_event_visitors_record_errors_as_strings() {
        let metadata = tracing::callsite! {
            name: "error field",
            kind: tracing::metadata::Kind::EVENT,
            target: module_path!(),
            level: tracing::Level::INFO,
            fields: error
        }
        .metadata();
        let error: &(dyn core::error::Error + 'static) = &TestError;
        let record = |visitor: &mut dyn field::Visit| {
            tracing::valueset!(metadata.fields(), error = error).record(visitor)
        };

        let mut spans = Vec::new();
        record(&mut SpanValueVisitor {
            record: |name, value| spans.push((name, value)),
        });
        assert_error_string(&spans);

        let mut events = Recorder(Vec::new());
        record(&mut EventBuilderVisitorWrapper::from(&mut events));
        assert_error_string(&events.0);
    }

    #[test]
    fn span_fields_support_inline_linear_and_large_sorted_regimes() {
        use tracing::callsite::DefaultCallsite;

        static NAMES_6: [&str; 6] = ["f5", "f4", "f3", "f2", "f1", "f0"];
        static CS_6: DefaultCallsite = DefaultCallsite::new(&META_6);
        static META_6: tracing::Metadata<'static> = tracing::Metadata::new(
            "Span6",
            module_path!(),
            tracing::Level::INFO,
            None,
            None,
            None,
            field::FieldSet::new(&NAMES_6, tracing_core::identify_callsite!(&CS_6)),
            tracing::metadata::Kind::SPAN,
        );
        let mut medium = SpanFields::from_metadata(&META_6);
        let mut v = ValueTypes::v_u64(42);
        medium.update("f0", &mut v);
        assert!(matches!(medium[5].value, ValueTypes::v_u64(42)));

        // > 32 fields exercises the sorted `u16` index path without panicking.
        static NAMES_36: [&str; 36] = [
            "f35", "f34", "f33", "f32", "f31", "f30", "f29", "f28", "f27", "f26", "f25", "f24",
            "f23", "f22", "f21", "f20", "f19", "f18", "f17", "f16", "f15", "f14", "f13", "f12",
            "f11", "f10", "f09", "f08", "f07", "f06", "f05", "f04", "f03", "f02", "f01", "f00",
        ];
        static CS_36: DefaultCallsite = DefaultCallsite::new(&META_36);
        static META_36: tracing::Metadata<'static> = tracing::Metadata::new(
            "Span36",
            module_path!(),
            tracing::Level::INFO,
            None,
            None,
            None,
            field::FieldSet::new(&NAMES_36, tracing_core::identify_callsite!(&CS_36)),
            tracing::metadata::Kind::SPAN,
        );
        let mut large = SpanFields::from_metadata(&META_36);
        let mut first = ValueTypes::v_u64(100);
        let mut last = ValueTypes::v_u64(999);
        large.update("f35", &mut first);
        large.update("f00", &mut last);
        assert!(matches!(large[0].value, ValueTypes::v_u64(100)));
        assert!(matches!(large[35].value, ValueTypes::v_u64(999)));
    }
}
