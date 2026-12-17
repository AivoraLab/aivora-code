# Aivora Code — build plan

Quyết định 17/12/2026: **kiến trúc tách crate rõ ràng, code tự viết.**
Windows-first, single agent v1,
provider OpenAI-compatible (DeepSeek mặc định, freellmapi cắm vào được).

## Kiến trúc crate

| Crate | Việc của nó |
|---|---|
| `aivora-provider` | Gọi model, streaming (M1), parse tool call. Không biết tool/session/UI |
| `aivora-protocol` | Event model versioned (turn/message/tool/usage), envelope có session + seq |
| `aivora-agent` | Vòng lặp turn, context, dispatch tool qua gate. Không UI |
| `aivora-tools` | Đúng 4 tool: read / write / edit / bash |
| `aivora-gate` | Một cổng permission duy nhất: allow/ask/deny theo rule, ghi log quyết định |
| `aivora-runtime` | Session bền + event log append-only trong SQLite, resume |
| `aivora-telemetry` | `.aivora/events.sqlite` trong project, query bằng SQL |
| `aivora-config` | `%USERPROFILE%\.aivora\config.toml` (Windows), `~/.aivora` nơi khác; AGENTS.md |
| binary `aivora` | REPL + `--print --output-format text\|json\|stream-json`; TUI ở M4 |

Hướng phụ thuộc (một chiều, không vòng):

```
aivora (bin) ──> aivora-agent ──> aivora-provider
      │               ├──────────> aivora-tools
      │               ├──────────> aivora-gate
      │               └──────────> aivora-protocol
      ├──────────> aivora-runtime
      ├──────────> aivora-telemetry ──> aivora-protocol
      └──────────> aivora-config
```

Nguyên tắc: harness gánh việc khó, model chỉ quyết trong khung hẹp.
Code validate mọi tool call, gate chặn trước khi chạy, context do
harness dọn. Model yếu/free vẫn chạy được.

## Milestones

- **M0 — chạy thật lần đầu.** Pass: `cargo check` xanh trên Windows;
  REPL đọc và sửa được một file thật qua DeepSeek trong thư mục
  throwaway; write/edit/bash hỏi gate trước khi chạy.
- **M1 — streaming + gate tử tế.** Pass: token stream ra màn hình;
  rule allow/ask/deny cấu hình được; deny thắng ask; log quyết định
  xem lại được.
- **M2 — protocol + resume.** Pass: tắt giữa session, `--resume`
  nối đúng chỗ; `--print --output-format stream-json` ra envelope
  đúng schema; event log trong SQLite khớp transcript.
- **M3 — telemetry + skills + compaction.** Pass: query được
  `.aivora/events.sqlite` theo session/tool; AGENTS.md + skills nạp
  đúng; session dài không vỡ context nhờ compaction.
- **M4 — TUI + hooks.** Pass: TUI dùng hằng ngày thay REPL; hook
  tool_call/tool_result chạy command ngoài; đa provider qua config.
- **M5 — Jev gate + verification.** Pass: aivora-harness Jev cắm
  trước tool dispatch; vòng verification chạy test tự động và chỉ
  báo xong khi có evidence. Sau M5 mới tính chief-of-staff đa agent.

## Non-goals (v1)

- Không đa agent / swarm trong v1.
- Không server HTTP/SSE, không Rune UI (đã park ở `parked/`, xem
  `parked/README.md`).
- Không provider riêng từng hãng: một đường OpenAI-compatible.
- Không commit `.aivora/` (telemetry chứa prompt + tool output).

## Trạng thái thật

Skeleton restructure 17/12/2026, chưa compile lần nào (máy build
không có cargo). Lần `cargo check` đầu tiên trên Windows là verify
thật đầu tiên; lỗi compile nếu có thì gửi log về sửa, đừng tự vá mò.
