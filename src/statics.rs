// Module for static variables that are used by the crate.

use core::{cmp, iter::FusedIterator};
extern crate alloc;
#[cfg(any(target_os = "windows", target_os = "linux"))]
use alloc::{boxed::Box, vec::Vec};

use crate::{
    _details::{EventMetadata, ParsedEventMetadata},
    sync::LazyLock,
};

// DOS resistance is not needed here.
// Since we are computing hashes once to generate the static lookup array,
// and then again every time an event is logged, we need the hashers
// for each step to return identical values. Whether those values are predictable
// or consistent across processes is unimportant.
static HASHER: ahash::RandomState = ahash::RandomState::with_seeds(
    17_616_942_133_695_121_499,
    9_565_839_503_509_016_163,
    2_756_528_679_765_226_774,
    228_784_672_216_536_063,
);

pub(crate) static GLOBAL_ACTIVITY_SEED: LazyLock<[u8; 16]> = LazyLock::new(|| {
    let now = crate::native::time::Timestamp::now().unix_nanoseconds() as u128;
    let seed = (now >> 64) as u64 | now as u64;
    let mut data = [0; 16];
    let (seed_half, _) = data.split_at_mut(8);
    seed_half.copy_from_slice(&seed.to_le_bytes());
    data[0] = 0;
    data
});

#[inline]
pub(crate) fn activity_id_from_seed(mut seed: [u8; 16], span_id: u64) -> [u8; 16] {
    if span_id != 0 {
        seed[0] = 1;
        seed[8..].copy_from_slice(&span_id.to_le_bytes());
    } else {
        seed[0] = 0;
    }
    seed
}

#[cfg(any(windows, target_os = "linux"))]
#[inline]
pub(crate) fn non_empty_activity_id(id: &[u8; 16]) -> Option<&[u8; 16]> {
    (id[0] != 0).then_some(id)
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
fn parse_metadata_pointers(mut raw_ptrs: Vec<*const EventMetadata>) -> Box<[ParsedEventMetadata]> {
    raw_ptrs.retain(|ptr| {
        #[cfg(windows)]
        {
            use crate::_details::EventMetadataPtr;
            // Other linked copies of the crate can contribute boundaries inside our range.
            if *ptr == EventMetadataPtr::START.0 || *ptr == EventMetadataPtr::STOP.0 {
                return false;
            }
        }
        !ptr.is_null()
    });
    if raw_ptrs.is_empty() {
        return Box::new([]);
    }

    // Remove duplicate pointers in the heap buffer without mutating the linker section.
    raw_ptrs.sort_unstable_by_key(|ptr| ptr.addr());
    raw_ptrs.dedup_by_key(|ptr| ptr.addr());

    let mut vec = Vec::with_capacity(raw_ptrs.len());
    for ptr in raw_ptrs {
        // SAFETY: After filtering padding and boundaries, only the `'static EventMetadata`
        // pointers emitted by `etw_event!` remain.
        let next = unsafe { &*ptr };
        let identity_hash = HASHER.hash_one(&next.identity);
        vec.push(ParsedEventMetadata {
            identity_hash,
            meta: next,
        });
    }

    let mut sorted = vec.into_boxed_slice();
    sorted.sort_unstable_by(|a, b| b.cmp(a));
    sorted
}

#[cfg(all(any(target_os = "windows", target_os = "linux"), not(miri)))]
fn process_static_metadata() -> Box<[ParsedEventMetadata]> {
    use crate::_details::EventMetadataPtr;

    let elem_size = core::mem::size_of::<EventMetadataPtr>();
    let start_ptr = core::hint::black_box(&raw const crate::native::_start__etw_kw);
    let stop_ptr = core::hint::black_box(&raw const crate::native::_stop__etw_kw);

    let start_addr = start_ptr.expose_provenance();
    let stop_addr = stop_ptr.expose_provenance();

    if start_addr == 0 {
        return Box::new([]);
    }

    // On Windows, the start and stop entries are sentry values at the start and end
    // of the .rdata$zRSETW_v1* subsections. Linux uses linker-synthesized section bounds.
    #[cfg(target_os = "windows")]
    let Some(start_addr) = start_addr.checked_add(elem_size) else {
        return Box::new([]);
    };

    let Some(byte_len) = stop_addr.checked_sub(start_addr) else {
        return Box::new([]);
    };
    debug_assert_eq!(byte_len % elem_size, 0);

    let count = byte_len / elem_size;
    if count == 0 {
        return Box::new([]);
    }

    let mut raw_ptrs = Vec::with_capacity(count);
    for i in 0..count {
        let slot_addr = start_addr + i * elem_size;
        // SAFETY: Every contribution in the linker section between start and stop is a
        // pointer-aligned `EventMetadataPtr` (or pointer-aligned zero padding). Reading
        // via exposed provenance avoids cross-object single-allocation provenance UB.
        let slot = unsafe {
            core::ptr::with_exposed_provenance::<EventMetadataPtr>(slot_addr).read_volatile()
        };
        raw_ptrs.push(slot.0);
    }

    parse_metadata_pointers(raw_ptrs)
}

#[cfg(all(any(target_os = "windows", target_os = "linux"), miri))]
fn process_static_metadata() -> Box<[ParsedEventMetadata]> {
    // Miri does not run a native linker to lay out custom link sections or synthesize
    // `__start__etw_kw` / `__stop__etw_kw`.
    let _ = parse_metadata_pointers;
    Box::new([])
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
static EVENT_METADATA: LazyLock<Box<[ParsedEventMetadata]>> =
    LazyLock::new(process_static_metadata);

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
static EVENT_METADATA: [ParsedEventMetadata; 0] = [];

impl core::cmp::PartialEq for ParsedEventMetadata {
    fn eq(&self, other: &Self) -> bool {
        cmp::Ordering::Equal == self.cmp(other)
    }
}

impl core::cmp::Eq for ParsedEventMetadata {}

impl core::cmp::PartialOrd for ParsedEventMetadata {
    fn partial_cmp(&self, other: &Self) -> Option<cmp::Ordering> {
        Some(self.cmp(other))
    }
}

// Order by hash only
impl core::cmp::Ord for ParsedEventMetadata {
    fn cmp(&self, other: &Self) -> cmp::Ordering {
        self.identity_hash.cmp(&other.identity_hash)
    }
}

#[inline]
pub(crate) fn get_event_metadata(
    id: &tracing::callsite::Identifier,
) -> Option<&'static crate::_details::EventMetadata> {
    let metadata: &[ParsedEventMetadata] = &EVENT_METADATA;
    if metadata.is_empty() {
        return None;
    }
    let identity_hash = HASHER.hash_one(id);
    let idx = metadata.partition_point(|other| other.identity_hash > identity_hash);
    let mut cur = idx;
    while cur < metadata.len() {
        let meta = &metadata[cur];
        if meta.identity_hash != identity_hash {
            return None;
        }

        if meta.meta.identity == *id {
            return Some(meta.meta);
        }

        cur += 1;
    }
    None
}

#[allow(dead_code)]
// Currently only used on Linux targets and the tests
pub(crate) fn event_metadata() -> impl FusedIterator<Item = &'static EventMetadata> {
    let metadata: &[ParsedEventMetadata] = &EVENT_METADATA;
    metadata.iter().map(|entry| entry.meta)
}

// Only one test function can be compiled into the module at a time, since the statics the macro produces are global
#[cfg(test)]
mod test {
    use tracing::Level;

    use crate::{etw_event, statics::event_metadata};

    // #[test]
    // fn test_none() {
    //     let mut sum = 0;
    //     for event in event_metadata() {
    //         sum += event.kw;
    //     }

    //     assert_eq!(sum, 0);
    // }

    // #[test]
    // fn test_one() {
    //     etw_event!(name: "TestEventWithKeyword1", Level::ERROR, 1, "An event with a name and keyword!");

    //     let mut sum = 0;
    //     for event in event_metadata() {
    //         sum += event.kw;
    //     }

    //     assert_eq!(sum, 1);
    // }

    #[test]
    fn test_ten() {
        etw_event!(name: "TestEventWithKeyword1", Level::ERROR, 1, "An event with a name and keyword!");
        etw_event!(name: "TestEventWithKeyword2", Level::WARN, 2, "An event with a name and keyword!");
        etw_event!(name: "TestEventWithKeyword3", Level::INFO, 3, "An event with a name and keyword!");
        etw_event!(name: "TestEventWithKeyword4", Level::DEBUG, 4, "An event with a name and keyword!");
        etw_event!(name: "TestEventWithKeyword5", Level::TRACE, 5, "An event with a name and keyword!");
        etw_event!(name: "TestEventWithKeyword6", Level::TRACE, 6, "An event with a name and keyword!");
        etw_event!(name: "TestEventWithKeyword7", Level::DEBUG, 7, "An event with a name and keyword!");
        etw_event!(name: "TestEventWithKeyword8", Level::INFO, 8, "An event with a name and keyword!");
        etw_event!(name: "TestEventWithKeyword9", Level::WARN, 9, "An event with a name and keyword!");
        etw_event!(name: "TestEventWithKeyword10", Level::ERROR, 10, "An event with a name and keyword!");

        #[cfg(all(any(target_os = "windows", target_os = "linux"), not(miri)))]
        let expected = 55;
        #[cfg(any(not(any(target_os = "windows", target_os = "linux")), miri))]
        let expected = 0;

        let barrier = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    barrier.wait();
                    let mut sum = 0;
                    for event in event_metadata() {
                        sum += event.kw;
                        assert!(core::ptr::eq(
                            super::get_event_metadata(&event.identity).unwrap(),
                            event,
                        ));
                    }
                    assert_eq!(sum, expected);
                });
            }
        });
    }

    #[cfg(any(target_os = "windows", target_os = "linux"))]
    #[test]
    fn parse_metadata_filters_nulls_deduplicates_and_sorts_descending() {
        use crate::_details::EventMetadata;
        use tracing::callsite::DefaultCallsite;

        static CALLSITE_A: DefaultCallsite = DefaultCallsite::new(&META_A);
        static META_A: tracing::Metadata<'static> = tracing::Metadata::new(
            "MetaA",
            module_path!(),
            Level::INFO,
            Some(file!()),
            Some(line!()),
            Some(module_path!()),
            tracing::field::FieldSet::new(&[], tracing_core::identify_callsite!(&CALLSITE_A)),
            tracing::metadata::Kind::EVENT,
        );
        static ETW_A: EventMetadata = EventMetadata {
            kw: 11,
            identity: tracing_core::identify_callsite!(&CALLSITE_A),
            event_tag: 1,
        };

        static CALLSITE_B: DefaultCallsite = DefaultCallsite::new(&META_B);
        static META_B: tracing::Metadata<'static> = tracing::Metadata::new(
            "MetaB",
            module_path!(),
            Level::WARN,
            Some(file!()),
            Some(line!()),
            Some(module_path!()),
            tracing::field::FieldSet::new(&[], tracing_core::identify_callsite!(&CALLSITE_B)),
            tracing::metadata::Kind::EVENT,
        );
        static ETW_B: EventMetadata = EventMetadata {
            kw: 22,
            identity: tracing_core::identify_callsite!(&CALLSITE_B),
            event_tag: 2,
        };

        assert!(super::parse_metadata_pointers(std::vec![]).is_empty());
        assert!(
            super::parse_metadata_pointers(std::vec![core::ptr::null(), core::ptr::null()])
                .is_empty()
        );

        let parsed = super::parse_metadata_pointers(std::vec![
            core::ptr::null(),
            &ETW_A,
            &ETW_B,
            core::ptr::null(),
            &ETW_A,
            &ETW_B,
        ]);
        assert_eq!(parsed.len(), 2);
        assert!(parsed[0].identity_hash >= parsed[1].identity_hash);
        assert_eq!(parsed.iter().map(|p| p.meta.kw).sum::<u64>(), 33);
    }

    #[cfg(all(windows, not(miri)))]
    #[test]
    fn windows_metadata_ranges_do_not_overlap() {
        use crate::_details::EventMetadataPtr;
        use core::hint::black_box;

        #[used]
        #[unsafe(link_section = ".rdata$zRSETW0")]
        static mut LEGACY_START: usize = 0;
        #[used]
        #[unsafe(link_section = ".rdata$zRSETW9")]
        static mut LEGACY_STOP: usize = 0;

        // Simulate another copy's boundaries falling inside the scanned range.
        #[used]
        #[unsafe(link_section = ".rdata$zRSETW_v1_5")]
        static PEER_BOUNDARIES: [EventMetadataPtr; 2] =
            [EventMetadataPtr::START, EventMetadataPtr::STOP];

        let legacy_start = black_box(&raw const LEGACY_START).addr();
        let legacy_stop = black_box(&raw const LEGACY_STOP).addr();
        let start = black_box(&raw const crate::native::_start__etw_kw).addr();
        let stop = black_box(&raw const crate::native::_stop__etw_kw).addr();
        let peer = black_box(&raw const PEER_BOUNDARIES).addr();
        assert!(legacy_start < legacy_stop);
        assert!(legacy_stop < start || stop < legacy_start);
        assert!(start < peer && peer + size_of_val(&PEER_BOUNDARIES) <= stop);
        assert!(event_metadata().next().is_some());
    }
}
