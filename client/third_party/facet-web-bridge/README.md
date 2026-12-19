# Embedded Facet bridge

MPL-2.0 source copied from the sibling Facet repository's facet-web-bridge crate (version 2.1.11). Kept in this checkout so LookLook can build reproducibly before the matching Facet release is published. Protocol dependency remains pinned to 24e81f7, matching facet-sdk.

Local differences: preserve validated workspace query parameters through link canonicalization; explicitly use HTTP for the loopback Selkies backend and disable its command channel; keep a dedicated supervisor thread alive for Linux parent-death semantics when embedded in Tokio. LookLook authenticates and proxies its HTTP/WebSocket traffic. There is no standalone daemon target in this embedded copy.

Sync lib.rs and session.rs with the maintained Facet crate when upgrading; remove the query compatibility shim after upgrading facet-proto. This bridge renders continuous native Facet streams and does not implement screenshot polling.
