# Aivora Code

Coding agent Rust, tự viết từ đầu
(provider / protocol / agent / tools / gate / runtime / telemetry).
Windows-first, single agent,
provider OpenAI-compatible. Kế hoạch: xem `BUILD-PLAN.md`.

## Chạy M0 trên Windows

Cần Rust (rustup) đã cài. Mở PowerShell trong thư mục repo:

```powershell
$env:AIVORA_BASE_URL = "https://api.deepseek.com/v1"
$env:AIVORA_API_KEY = "<key cua cau>"
.\run-m0.ps1 -Model "<model id dung cua provider>"
```

`run-m0.ps1` chạy `cargo check` trước, xanh mới `cargo run`.
Model id phải đúng id của provider/router đang dùng
(freellmapi thì trỏ `AIVORA_BASE_URL` vào endpoint của nó).

**Test trong thư mục throwaway.** Gate hỏi trước write/edit/bash,
nhưng M0 chưa có sandbox: đừng chạy trong repo thật, đừng bấm
`--yes` ngoài thư mục rác.

Task test M0: bảo nó đọc rồi sửa một file thật, ví dụ
"doc file hello.txt roi doi loi chao thanh tieng Viet".

## Chế độ script

```powershell
cargo run -- --model "<model id>" --print "tom tat README.md" --output-format stream-json
```

`--output-format text|json|stream-json`. Print mode: gate Ask bị
từ chối trừ khi thêm `--yes`. `--resume <session-id>` nối session cũ.

## Dữ liệu nằm đâu

- Session + event log: `%USERPROFILE%\.aivora\sessions.db`
- Telemetry của project: `.aivora\events.sqlite` trong thư mục chạy
  (chứa prompt + tool output, **không commit**)
- Config tùy chọn: `%USERPROFILE%\.aivora\config.toml`
  hoặc `aivora.toml` trong thư mục chạy

## Trạng thái

Chưa compile lần nào (máy viết code không có cargo). Lần chạy đầu
trên Windows là verify thật; có lỗi thì gửi nguyên log.
