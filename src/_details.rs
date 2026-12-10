// Module for internal structs that need to be publicly accessible,
// but should not be directly used by consumers of the crate.
//
// Implementations for these structs are contained in other files.

pub use {tracing, tracing_core};

// Public with public fields because the `etw_event!` macro needs to create it at invocation site.
#[doc(hidden)]
#[repr(C)]
pub struct EventMetadata {
    pub kw: u64,
    pub identity: tracing::callsite::Identifier,
    pub event_tag: u32,
}

const _: () = {
    const fn assert_sync<T: Sync>() {}
    assert_sync::<EventMetadata>();
};

// Wrapper so static linker-section entries can be immutable rather than `static mut`.
#[doc(hidden)]
#[repr(transparent)]
#[derive(Clone, Copy)]
pub struct EventMetadataPtr(pub *const EventMetadata);

impl EventMetadataPtr {
    pub const NONE: Self = Self(core::ptr::null());
    #[cfg(windows)]
    pub(crate) const START: Self = Self(core::ptr::without_provenance(1));
    #[cfg(windows)]
    pub(crate) const STOP: Self = Self(core::ptr::without_provenance(2));
}

// SAFETY: `EventMetadata` is `Sync` and pointers stored in `EventMetadataPtr`
// only ever reference immutable `'static` `EventMetadata` items (or null/sentry values).
unsafe impl Sync for EventMetadataPtr {}

// An EventMetadata with a hash, because Identity doesn't implement comparisons but we need a stable ordering.
#[derive(Clone)]
pub(crate) struct ParsedEventMetadata {
    pub(crate) identity_hash: u64,
    pub(crate) meta: &'static EventMetadata,
}
