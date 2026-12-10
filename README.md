# tracing-etw-user_events

[ETW][etw] and [EventHeader formatted user_events][eventheader] layer for [`tracing`].

[![Crates.io][crates-badge]][crates-url]
[![Documentation][docs-badge]][docs-url]
[![MIT licensed][mit-badge]][mit-url]
[![Build Status][actions-badge]][actions-url]
![maintenance status][maint-badge]

## Overview

This layer emits tracing events as Windows ETW events or Linux user-mode tracepoints
(user_events with the [EventHeader](https://github.com/microsoft/LinuxTracepoints/tree/main/libeventheader-tracepoint)
encoding; requires a Linux 6.4+ kernel).

*Note*: Linux kernels without user_events support will not log any events.

Other platforms use a no-op exporter: providers are always disabled and no
events are emitted.

## Quickstart

For a `std` application, add these dependencies to `Cargo.toml`:

```toml
[dependencies]
tracing = "0.1"
tracing-etw = "0.4"
tracing-subscriber = "0.3"
```

Install the layer once at application startup, then use ordinary `tracing` macros:

```rust
use tracing_etw::LayerBuilder;
use tracing_subscriber::prelude::*;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let layer = LayerBuilder::new("ExampleProvBasic").build()?;
    tracing_subscriber::registry().with(layer).try_init()?;

    tracing::info!(request_id = 42u64, "Request completed");
    Ok(())
}
```

`cargo run` does not print the event to the terminal. To see it in a trace,
enable `ExampleProvBasic` at level `INFO` and keyword `1` before the event
fires. The record contains `request_id = 42`. If you also want terminal
output, add a `tracing_subscriber::fmt::layer()` alongside the native layer,
as in the [basic example](examples/basic.rs).

## Provider identity and filtering

The **provider** is what the collector enables. Choose a stable name; for a
name that works on both platforms, use ASCII letters, digits, and underscores.

| Platform | How to select the quickstart event |
| --- | --- |
| Windows ETW | Enable the provider GUID at Informational level with keyword mask `0x1`. By default the GUID is derived from `ExampleProvBasic`; use `get_provider_id()` on the builder to read it, or `with_provider_id()` to supply an existing GUID. |
| Linux `user_events` | Select `user_events:ExampleProvBasic_L4K1`. Each level/keyword pair is a separate tracepoint: `L4` is Informational and `K1` is the exact keyword, not a mask. The ETW GUID is not used. |

Ordinary `tracing` events and spans use keyword `1` unless you change it with
`with_default_keyword()`. Use `etw_event!` on either platform when a collector
needs a stable event name and an explicit keyword. For example, this event
uses `0x2` instead of the provider's default:

```rust
tracing_etw::etw_event!(name: "RequestCompleted", tracing::Level::INFO, 0x2, request_id = 42u64);
```

A **target** routes Rust events and spans to a layer; it does not enable a
provider in the collector. `build()` accepts any target. To send only matching
targets to this provider, replace `build()` with `build_with_target("requests")`
and log with `tracing::info!(target: "requests", request_id = 42u64, "Request completed")`.
The layer matches target prefixes `requests` and `ExampleProvBasic` (the provider
name). Collector level and keyword filtering still applies, and other layers
in the registry keep their own filters.

## Standalone subscriber

The default `std` feature enables integration with `tracing-subscriber`'s span
registry through `LayerBuilder::build()` / `build_layer()`. These registry
builders are only available with `std`. `LayerBuilder::build_subscriber()`
constructs a standalone `tracing::Subscriber` with either feature configuration,
and is the builder to use when `std` is disabled. Each builder has the same
signature regardless of features, so enabling `std` elsewhere in a dependency
graph does not change the meaning of existing calls.

The standalone subscriber tracks entered spans per thread and subscriber,
including nested and repeated entries. Span clones, entered spans, and live
children retain span data until their references are released. Contextual
children and events use the currently entered span; explicit parents and
explicit roots override that context.

Disabling the `std` feature selects `no_std + alloc` on Windows and Linux.
The native backends still require operating-system services and an allocator;
this is not support for a freestanding `no_std` target. The default
`opentelemetry` feature also enables `std`, so disable default features to
select the standalone-only configuration.

```toml
[dependencies]
tracing-etw = { version = "0.4", default-features = false }
tracing = { version = "0.1", default-features = false }
```

Use `LayerBuilder::build_subscriber()` and install the subscriber
with `tracing::subscriber::set_global_default`. A no-std executable must also
provide its panic handler and native startup, in addition to an allocator.
Neither `tracing-subscriber` nor OpenTelemetry is required in this configuration.

Without `std`, entered spans on Windows are tracked per fiber. Thread or fiber
cleanup is not guaranteed at process termination. The `no_std` backends must
not be used from a DLL or shared object that can be unloaded (`FreeLibrary` /
`dlclose`) while threads that logged are still running, because their cleanup
callbacks can outlive the module.

## OpenTelemetry span IDs

Only Common Schema output writes trace and span IDs as text (on events and span
stops; Common Schema does not emit span start events). When no valid
OpenTelemetry context is available—including for the standalone subscriber or
layers that are never registered, such as replacements installed with
`tracing_subscriber::reload::Handle::reload` or layers inside a subscriber
shared through `Arc`—it writes local `spanId` (and `parentId`) values and omits
`traceId`.

## MSRV

Minimum supported Rust version is 1.85 (edition 2024).

## Breaking Changes

Breaking changes between released versions, and how to resolve them.

### 0.3 to 0.4

- **Minimum supported Rust version is now 1.85** (edition 2024, previously 1.82).
  Update the toolchain.
- **New default features: `std` and `opentelemetry`.** 0.3 had no default
  features. The registry-backed builders (`build()`, `build_layer()`,
  `build_with_target()`), `EtwFilter`, and
  `tracing-subscriber` integration now require `std`. Dependents that set
  `default-features = false` must add `features = ["std"]` (and
  `"opentelemetry"` if needed) to keep using `tracing-subscriber` layers, or
  switch to `LayerBuilder::build_subscriber()` for the standalone subscriber.
- **The `global_filter` feature and `LayerBuilder::build_global_filter()` were
  removed.** Remove the feature from `Cargo.toml` and replace
  `build_global_filter()` with `build()` (or `build_with_target()`). These apply
  ETW/user_events enablement as a per-layer filter, so events that are not
  enabled by a collector are skipped by the ETW layer only; other layers in the
  subscriber are no longer filtered by ETW/user_events enablement. Add your own
  filters to those layers if they relied on it.
- **OpenTelemetry integration requires `tracing-opentelemetry` 0.34** (previously
  0.32) and `opentelemetry` 0.33. Update those dependencies to matching versions
  so span contexts are found.
- **Linux requires `eventheader` / `eventheader_dynamic` 0.5 or later.**
- **Provider names and groups are validated more strictly.** The `build*`
  methods now return `EtwError::InvalidProviderNameCharacters` for empty
  provider names (and, on Windows, names containing NUL),
  `EtwError::TooManyCharacters` for Windows names of 32 KB or more (previously
  a panic) and Linux names of 234 characters or more, and
  `EtwError::InvalidProviderGroupCharacters` for empty Linux provider groups.
  Handle these errors or use a valid name.
- **Common Schema `__csver__` is an unsigned 16-bit integer on both platforms.**
  Update decoders that expect a signed field or a 32-bit Linux payload.
- **Event payloads changed in some edge cases.** A field whose `Debug`
  implementation returns an error is now logged as an empty string instead of
  being omitted. Common Schema events omit `ext_dt.traceId` when there is no
  OpenTelemetry trace ID, omit `PartC` when there are no fields, and keep a
  non-string `message` field as `message` rather than panicking. Update
  consumers that relied on the previous payload shape.

## Development

See the [development instructions](DEVELOPMENT.md) for testing, benchmarking,
and implementation details.

[etw]: https://learn.microsoft.com/windows/win32/etw/about-event-tracing
[eventheader]: https://github.com/microsoft/LinuxTracepoints/tree/main/libeventheader-tracepoint
[`tracing`]: https://crates.io/crates/tracing

[crates-badge]: https://img.shields.io/crates/v/tracing-etw.svg
[crates-url]: https://crates.io/crates/tracing-etw
[docs-badge]: https://docs.rs/tracing-etw/badge.svg
[docs-url]: https://docs.rs/tracing-etw
[mit-badge]: https://img.shields.io/badge/license-MIT-blue.svg
[mit-url]: LICENSE
[actions-badge]: https://github.com/microsoft/tracing-etw/actions/workflows/rust.yml/badge.svg
[actions-url]:https://github.com/microsoft/tracing-etw/actions/workflows/rust.yml
[maint-badge]: https://img.shields.io/badge/maintenance-experimental-blue.svg
