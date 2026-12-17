# parked/

Hướng cũ (28/11/2026): jcode-brain + HTTP/SSE server + Rune session-view UI.
Đã park ngày 17/12/2026 khi chốt kiến trúc crate hiện tại.

- `aivora-core/` — vòng lặp agent cũ, thay bằng `crates/aivora-agent`.
- `aivora-server/` — HTTP+SSE API (axum 0.8, route đã sửa `{id}` trong bản preflight).
- `aivora-ui/` — Transcript shape cho Rune, kèm RUNE-EMBEDDING.md.
- `serve.rs` — binary server cũ.

Không xóa, không build (không nằm trong workspace members).
Muốn hồi sinh hướng này thì chốt lại trước M2, đừng trộn hai kiến trúc.
