# Bàn giao — Aivora Code

Ghi lại để một phiên khác (agent khác, hoặc bạn sau vài ngày) nhận việc mà không phải dò lại lịch sử. Đọc mục 1 và 2 trước, phần còn lại tra khi cần.

Cập nhật lần cuối: sau khi PR #10 merge (`f1e5aa6`).

## 1. Đang ở đâu

| Thứ | Giá trị |
|---|---|
| Nhánh làm việc | `feat/m3.5-protocol-gate` |
| HEAD | `f1e5aa6` — Merge pull request #10 from AivoraLab/feat/slash-palette |
| Đã merge | #9 (`2205cf0`, core loop + compaction), #10 (`f1e5aa6`, slash palette) |
| Issue còn mở | #8 (TUI slash palette) — PR ghi `Closes #8` nhưng base là nhánh feature, không phải `main`, nên GitHub **không** tự đóng |
| Nhánh còn trên remote | `feat/slash-palette` (`593fd8e`), chưa xoá |
| Issue nền | #7 (core loop / registry lệnh) — Pha 0 đã xong: `aivora_tui::commands` là nguồn duy nhất cho `/help`, banner và handler |

## 2. Tách worktree cho từng phiên (quan trọng)

Đừng để hai agent dùng chung một working tree. Lần trước chúng tôi đã giẫm chân nhau: một phiên đổi nhánh giữa lúc phiên kia đang chạy, và `target\debug\aivora.exe` bị khoá làm `cargo` báo `Access is denied`.

```bash
cd /d/Kaiyo/Project/aivora-code
git fetch origin

# một worktree cho mỗi việc; tên thư mục = tên việc
git worktree add ../aivora-palette  -b feat/xxx origin/feat/m3.5-protocol-gate
git worktree add ../aivora-hotfix   -b fix/yyy  origin/feat/m3.5-protocol-gate

git worktree list
git worktree remove ../aivora-palette   # khi xong
```

Mỗi worktree có `target/` riêng, nghĩa là mỗi cái tốn vài GB và build lại từ đầu. Muốn tiết kiệm đĩa thì đặt chung:

```bash
export CARGO_TARGET_DIR=/d/Kaiyo/Project/.cargo-target
```

Nhưng khi dùng chung thì các phiên **tuần tự hoá** lẫn nhau (cargo khoá thư mục build), và `target/debug/aivora.exe` có thể bị process của phiên khác giữ. Chọn một trong hai: đĩa rẻ, hoặc thời gian rẻ.

Mở phiên mới trong worktree: `cd ../aivora-palette` rồi khởi động agent ở đó; `AGENTS.md` ở gốc repo vẫn áp dụng vì nó nằm trên đường dẫn.

## 3. Build bản dùng thật

Máy này **không có MSVC linker** (`link.exe` trên PATH là coreutils của Git Bash, không có VC++ workload), nên build bằng toolchain GNU:

```bash
cd /d/Kaiyo/Project/aivora-code
cargo +stable-x86_64-pc-windows-gnu build --release
```

Binary: `target/release/aivora.exe`. Chạy thử:

```bash
AIVORA_BASE_URL=... AIVORA_API_KEY=... target/release/aivora.exe --model <id>
```

CI vẫn build bằng MSVC trên `windows-latest`, nên bản MSVC do CI xác nhận; bản GNU ở đây là bản chạy được trên máy này. Nếu cần bản phân phối, nên build trên máy có MSVC hoặc thêm `[profile.release]` (xem mục 7).

Muốn nhỏ hơn nữa thì thêm vào `Cargo.toml` (chưa làm, vì đổi cấu hình build ảnh hưởng CI):

```toml
[profile.release]
lto = "thin"
codegen-units = 1
strip = "symbols"
panic = "abort"
```

## 4. Cổng kiểm tra (chạy trước mọi lần push)

```bash
cargo +stable-x86_64-pc-windows-gnu fmt --check
cargo +stable-x86_64-pc-windows-gnu clippy --workspace --all-targets -- -D warnings
cargo +stable-x86_64-pc-windows-gnu test --workspace --no-fail-fast
cargo +stable-x86_64-pc-windows-gnu test --test tui_pty
```

Cây sau merge `f1e5aa6`: **340 passed, 0 failed**, `tui_pty` **4 passed**. Nếu số này khác, hỏi trước khi tin.

## 5. Vừa có gì trong TUI

Palette lệnh `/` (issue #8, PR #10):

- `crates/aivora-tui/src/palette.rs` — state machine: item + nguồn (`builtin`/`project`/`user`), nhận diện chế độ lệnh, lọc (tiền tố trước, rồi substring, không phân biệt hoa thường), chọn dòng, cửa sổ cuộn, completion. Thuần, không terminal — 10 test.
- `crates/aivora-tui/src/palette_view.rs` — vẽ popup 2 cột, khung bo góc, highlight, thumb. 8 test trên `TestBackend`, có 1×1.
- `crates/aivora-tui/src/lib.rs` — `App.commands` + `App.palette`, `refresh_palette`/`palette_step`/`palette_complete`/`palette_enter`, dấu nhắc `/`, popup vẽ đè đáy trang, `press` bỏ qua khi popup mở.
- `src/main.rs` — `palette_items()` dựng danh sách từ `aivora_tui::commands::COMMANDS` + skill discovery; `skill_source()` gán nhãn theo root mà `aivora_config::skill_dirs` đã đi.

Điểm nối cũ vẫn giữ: lệnh trong `/help`, banner, popup đều đọc `commands::COMMANDS`, và test `every_advertised_command_has_a_handler_in_both_surfaces` giữ hai surface khớp nhau.

## 6. Việc còn treo

- [ ] Đóng issue #8 (kèm link merge `f1e5aa6`), vì base là nhánh feature nên nó không tự đóng.
- [ ] Xoá nhánh `feat/slash-palette` (local + remote) nếu không giữ để tra.
- [ ] Thumb trong palette đặt theo `offset` nên monotonic, không tỉ lệ với tổng số dòng. Muốn chuẩn thì thêm `total: usize` vào `PaletteView`, điền trong `Palette::view()`, rồi tính vị trí thumb theo `offset`/`total`. Ghi chú đang nằm ở `palette_view::thumb_row`.
- [ ] Popup chưa highlight phần khớp trong mô tả.
- [ ] `docs/testing.md` và `CHANGELOG.md` đã cập nhật cho palette; nếu thêm test mới thì nhớ thêm vào bảng trong `docs/testing.md`.

## 7. Bẫy đã đụng, đừng đụng lại

- **Rebase nuốt khai báo module.** `faa3f00` trên base xoá `pub mod palette;` và `mod palette_view;` (vì nhánh đó không ship hai file ấy). Rebase báo "successfully rebased" mà không conflict, và Git lấy bản xoá — cây không compile dù rebase bảo xong. Luôn build ngay sau rebase, và kiểm `grep -c "mod palette" crates/aivora-tui/src/lib.rs`.
- **Dấu nhắc `/` không được vẽ hai lần.** Dấu `/` đầu thuộc về marker: `composer_body()` bỏ nó khỏi chuỗi được vẽ *và* được đo (`composer_height`), nếu chỉ bỏ khi vẽ thì hộp cao lệch một dòng.
- **Enter với danh sách lọc rỗng** phải rơi xuống composer, không được "đã xử lý" — nếu không người dùng phải bấm Esc mới gõ tiếp được.
- **Nhãn skill** theo root của `skill_dirs`, không theo `starts_with(cwd)`: chạy từ home thì skill cá nhân sẽ bị gắn nhầm `project`.
- **PTY test cần hai ngưỡng thời gian**: `STARTUP` 8s cho lần vẽ đầu (cả suite chạy song song làm chậm khởi động, 3s từng flake), `DEADLINE` 2s cho mọi phản hồi sau. Không dùng `sleep`.
- **Snapshot chỉ tất định khi frame tĩnh**: `busy = false`, thời gian vẽ cố định (`t = 1.0`), duration phải `insert` tay.
- **`target/debug/aivora.exe` bị khoá** khi phiên khác đang chạy `tui_pty` — `cargo` báo `Access is denied (os error 5)`, không phải lỗi code. Chờ hoặc dùng worktree riêng.

## 8. Liên kết

- Issue #8 — https://github.com/AivoraLab/aivora-code/issues/8
- PR #10 — https://github.com/AivoraLab/aivora-code/pull/10 (đã merge)
- Báo cáo trên issue #8 — https://github.com/AivoraLab/aivora-code/issues/8#issuecomment-7870349726
- Trả lời review — https://github.com/AivoraLab/aivora-code/pull/10#issuecomment-7870735633
- Ghi chú rebase — https://github.com/AivoraLab/aivora-code/pull/10#issuecomment-7871111088

## 9. Cách phiên này làm việc: điều phối + subagent

Chủ repo (Kaiyo) muốn phiên điều phối **chia việc rồi gọi subagent**, không tự
gõ hết:

- Việc chia được thành từ hai phần độc lập (khác file, khác crate, khác câu hỏi)
  thì tách, mỗi phần một subagent, chạy song song rồi tổng hợp.
- Việc nhỏ — một lệnh, một file, một quyết định cần ngay — thì tự làm.
- Trước khi giao phải tự khảo sát để viết brief tự đứng một mình: subagent
  không thấy lịch sử của phiên điều phối.
- Mỗi subagent một phạm vi file riêng; chỗ giao nhau thì phiên điều phối cầm.
- `cargo fmt --check`, `clippy --workspace --all-targets -- -D warnings` và
  `test --workspace` là cổng chung, phiên điều phối chạy ở cuối vì chỉ nó thấy
  cả cây. Subagent tự `cargo check` phần mình trước khi trả bài.
- Báo cáo tách rõ ba loại: subagent làm gì, cái gì đã kiểm bằng lệnh thật, cái
  gì chưa kiểm được.

Luật này nằm ở `~/.vibe/AGENTS.md` (mọi repo đọc), mục này để đồng nghiệp và
agent vào sau đọc được mà không cần biết file kia.
