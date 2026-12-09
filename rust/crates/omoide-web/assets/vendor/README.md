# Browser renderers

Vendored from the existing React dependency installation; no CDN scripts are
loaded at runtime. Libraries load on demand, once per browser document.

| Library | Version | File | SHA-256 |
|---|---|---|---|
| Leaflet | 1.9.4 | `leaflet/leaflet.js` | `db49d009c841f5ca34a888c96511ae936fd9f5533e90d8b2c4d57596f4e5641a` |
| AntV G6 | 5.0.51 | `g6/g6.min.js` | `ebb936feb2e16f02daadbba736f090bb2570ca954df8b0127532eeb7f16f7b2b` |

Upstream licenses accompany each library. Leaflet's CSS and image directory are
kept together so relative image URLs work after Dioxus copies the asset folder.
The G6 bundle is its upstream UMD distribution. Rust owns the API calls and
application state; `src/interop/bridge.js` owns renderer objects and DOM nodes.
