# Bàn giao — Aivora Code

Ghi lại để một phiên khác (agent khác, hoặc bạn sau vài ngày) nhận việc mà không phải dò lại lịch sử. Đọc mục 1 và 2 trước, phần còn lại tra khi cần.

Cập nhật lần cuối: `main` tại `05bfde5`, sau release 0.3.3.

## 1. Đang ở đâu

| Thứ | Giá trị |
|---|---|
| Nhánh làm việc | `main` (cây sạch) |
| HEAD | `05bfde5` — docs(changelog): the round after the release notes were written |
| `origin/main` | `b7ba474` — **remote chậm hơn máy này 6 commit**, chưa push |
| Version workspace | `0.3.3` (`Cargo.toml` dòng 23), `CHANGELOG.md` mục mới nhất `[0.3.3] - 2026-12-26` |
| Release đã ra từ `f1e5aa6` | 0.3.1 (`v0.3.1`, 2026-12-24), 0.3.2 (`v0.3.2`, 2026-12-25), 0.3.3 (2026-12-26 — **chưa có tag `v0.3.3`**) |
| 6 commit chưa push | `d27146f` (key dán vào form), `a8b9195` (`list_dir`/search dừng được ở độ sâu), `1de859a` (prompt thôi dạy shell), `8007fa5` (Windows: chương trình thường khởi động không qua shell), `c688b6c` (chuỗi lệnh xét từng đoạn), `05bfde5` (changelog) |
| Đã có trong 0.3.x | MCP client + dock `/mcp` (0.3.2), `aivora setup` + `aivora uninstall` (0.3.2), giao diện hai thứ tiếng (0.3.3), `/settings` (0.3.3), tự cập nhật im lặng (0.3.3) |
| CI | job trên `main` **đỏ trên Linux**; máy này xanh (mục 4) |
| Issue #8 | **không đọc được từ repo** — trạng thái chưa biết, phải mở GitHub mới nói được |
| Nhánh còn trên remote | `feat/slash-palette` (`593fd8e`), chưa xoá |
| Issue nền | #7 (core loop / registry lệnh) — Pha 0 đã xong: `aivora_tui::commands` là nguồn duy nhất cho `/help`, banner và handler |

## 2. Tách worktree cho từng phiên (quan trọng)

Đừng để hai agent dùng chung một working tree. Lần trước chúng tôi đã giẫm chân nhau: một phiên đổi nhánh giữa lúc phiên kia đang chạy, và `target\debug\aivora.exe` bị khoá làm `cargo` báo `Access is denied`.

```bash
cd /d/Kaiyo/Project/aivora-code
git fetch origin

# một worktree cho mỗi việc; tên thư mục = tên việc
# nhánh gốc là `main`, không phải `origin/main` (remote đang chậm 6 commit)
git worktree add ../aivora-palette  -b feat/xxx main
git worktree add ../aivora-hotfix   -b fix/yyy  main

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

CI vẫn build bằng MSVC trên `windows-latest`, nên bản MSVC do CI xác nhận; bản GNU ở đây là bản chạy được trên máy này. Nếu cần bản phân phối thì build trên máy có MSVC — profile release đã đặt sẵn trong `Cargo.toml` (xem dưới).

Profile release **đã có**, không phải thêm nữa (`Cargo.toml` dòng 119–122, comment giải thích ở dòng 109–118):

```toml
[profile.release]
lto = "thin"
codegen-units = 1
strip = "symbols"
```

`panic = "abort"` **cố ý không đặt**. `execute_guarded` trong `crates/aivora-agent/src/lib.rs:2374` bọc mọi lệnh gọi tool trong `std::panic::catch_unwind`, nên một tool panic chỉ là một lệnh thất bại và lượt chạy đi tiếp; abort thì một tool hỏng mang cả phiên đi theo. Lý do này ghi ngay trong comment của `Cargo.toml`.

## 4. Cổng kiểm tra (chạy trước mọi lần push)

```bash
cargo +stable-x86_64-pc-windows-gnu fmt --check
cargo +stable-x86_64-pc-windows-gnu clippy --workspace --all-targets -- -D warnings
cargo +stable-x86_64-pc-windows-gnu check --workspace --all-targets
cargo +stable-x86_64-pc-windows-gnu test --workspace --no-fail-fast
cargo +stable-x86_64-pc-windows-gnu test --test tui_pty
```

`check` có mặt vì CI chạy nó (`.github/workflows/ci.yml`), nên máy này phải chạy trước.

Cây tại `05bfde5`: **1845 passed, 0 failed, 2 ignored**, `tui_pty` **4 passed**; `fmt`, `clippy` và `check` đều sạch. Nếu số này khác, hỏi trước khi tin.

## 5. Vừa có gì trong TUI

Palette lệnh `/` (issue #8, PR #10):

- `crates/aivora-tui/src/palette.rs` — state machine: item + nguồn (`builtin`/`project`/`user`), nhận diện chế độ lệnh, lọc (tiền tố trước, rồi substring, không phân biệt hoa thường), chọn dòng, cửa sổ cuộn, completion. Thuần, không terminal — 10 test.
- `crates/aivora-tui/src/palette_view.rs` — vẽ popup 2 cột, khung bo góc, highlight, thumb. 8 test trên `TestBackend`, có 1×1.
- `crates/aivora-tui/src/state.rs` + `app_input.rs` — `App.commands` + `App.palette` (`state.rs` dòng 198–200), `refresh_palette`/`palette_step`/`palette_complete`/`palette_enter` (`app_input.rs`), dấu nhắc `/`, popup vẽ đè đáy trang; `app_mouse.rs` nhận click/wheel khi popup mở.
- `src/skills_cmd.rs:214` — `palette_items()` dựng danh sách từ `aivora_tui::commands::COMMANDS` + skill discovery; `skill_source()` gán nhãn theo root mà `aivora_config::skill_dirs` đã đi; hàm nhận `lang` nên mỗi mục nói đúng thứ tiếng đang dùng. Được gọi từ `src/host.rs:205`. (Trước đây hàm này nằm trong `src/main.rs` — đừng tìm ở đó nữa.)

Điểm nối cũ vẫn giữ: lệnh trong `/help`, banner, popup đều đọc `commands::COMMANDS`, và test `every_advertised_command_has_a_handler_in_both_surfaces` giữ hai surface khớp nhau.

## 6. Việc còn treo

- [ ] Push 6 commit đang nằm trên `main`, hoặc ghi lại vì sao chưa push: `origin/main` còn ở `b7ba474`.
- [x] CI trên `main` đỏ ở job Linux — đã sửa trong cây làm việc: `launching_config` nay có `#[cfg(windows)]` (bẫy cuối mục 7). Máy này không chạy được job Linux, nên câu trả lời đến từ lần push tới.
- [ ] `/compact` có trong `REPL_COMMANDS` và trong cả hai `/help`, nhưng `src/repl.rs` không có nhánh nào cho nó — gõ ở REPL thì rơi vào dòng "unknown command". Test `every_advertised_command_has_a_handler_in_both_surfaces` chỉ so hai danh sách hằng, nên không bắt được. Sửa: thêm nhánh `compact` vào `src/repl.rs`, và cho test so với danh sách nhánh thật.
- [ ] Issue #8 — **trạng thái chưa biết**: repo không nói được, phải mở GitHub xem còn mở hay đã đóng. Đừng tin dòng `Closes #8` trong PR #10: base của nó là nhánh feature, không phải `main`.
- [ ] Xoá nhánh `feat/slash-palette` (local + remote) nếu không giữ để tra — `git branch -a` vẫn thấy cả hai.
- [ ] Dọn worktree: `worktrees/aivora-core` (nhánh `aivora-core-write-shell`, `8bf9f07`) và `worktrees/aivora-tui` (nhánh `aivora-tui`, `43fb8d2`) nằm ngay trong repo và **0 commit hơn `main`** — cũ, xoá được bằng `git worktree remove worktrees/aivora-core` (và tương tự cho cái kia). Còn một cái `prunable` đăng ký dưới thư mục temp (`C:/Users/Admin/AppData/Local/Temp/aivora-ci-check`): `git worktree prune`.
- [ ] Thumb trong palette đặt theo `offset` nên monotonic, không tỉ lệ với tổng số dòng — vẫn còn nguyên (`palette_view::thumb_row`, dòng 231–239). Muốn chuẩn thì thêm `total: usize` vào `PaletteView`, điền trong `Palette::view()`, rồi tính vị trí thumb theo `offset`/`total`.
- [ ] Popup chưa highlight phần khớp trong mô tả — cũng vẫn còn: `palette_view.rs` chỉ tô cả dòng đang chọn, `summary` được vẽ một span, không tách span cho đoạn khớp.
- [ ] `docs/testing.md` và `CHANGELOG.md` đã cập nhật cho palette; nếu thêm test mới thì nhớ thêm vào bảng trong `docs/testing.md`.

## 7. Bẫy đã đụng, đừng đụng lại

- **Rebase nuốt khai báo module.** `faa3f00` trên base xoá `pub mod palette;` và `mod palette_view;` (vì nhánh đó không ship hai file ấy). Rebase báo "successfully rebased" mà không conflict, và Git lấy bản xoá — cây không compile dù rebase bảo xong. Luôn build ngay sau rebase, và kiểm `grep -c "mod palette" crates/aivora-tui/src/lib.rs`.
- **Dấu nhắc `/` không được vẽ hai lần.** Dấu `/` đầu thuộc về marker: `composer_body()` bỏ nó khỏi chuỗi được vẽ *và* được đo (`composer_height`), nếu chỉ bỏ khi vẽ thì hộp cao lệch một dòng.
- **Enter với danh sách lọc rỗng** phải rơi xuống composer, không được "đã xử lý" — nếu không người dùng phải bấm Esc mới gõ tiếp được.
- **Nhãn skill** theo root của `skill_dirs`, không theo `starts_with(cwd)`: chạy từ home thì skill cá nhân sẽ bị gắn nhầm `project`.
- **PTY test cần hai ngưỡng thời gian**: `STARTUP` 8s cho lần vẽ đầu (cả suite chạy song song làm chậm khởi động, 3s từng flake), `DEADLINE` 2s cho mọi phản hồi sau. Không dùng `sleep`.
- **Snapshot chỉ tất định khi frame tĩnh**: `busy = false`, thời gian vẽ cố định (`t = 1.0`), duration phải `insert` tay.
- **`target/debug/aivora.exe` bị khoá** khi phiên khác đang chạy `tui_pty` — `cargo` báo `Access is denied (os error 5)`, không phải lỗi code. Chờ hoặc dùng worktree riêng.
- **Helper chỉ test Windows dùng là dead code trên Linux.** Đặt `#[cfg(windows)]` ở `#[test]` mà quên hàm phụ nó gọi thì trên Linux hàm phụ không còn ai dùng, `clippy --workspace --all-targets -- -D warnings` báo `function is never used` và job Linux đỏ — `main` đỏ đúng vì thế. `crates/aivora-mcp/tests/stdio.rs` là ca thật: `launching_config()` (dòng 343) chỉ được gọi từ test `#[cfg(windows)]` `a_grandchild_goes_with_the_server_that_started_it`, trong khi `is_running` và `grandchild_pid` đã được gắn `cfg` từ trước. Cách sửa là gắn `#[cfg(windows)]` cho helper cùng với test dùng nó. Máy Windows xanh không nói gì về job Linux — chạy `cargo check --workspace --all-targets` trước khi push.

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

Luật này chép lại ở đây để đồng nghiệp và agent vào sau đọc được ngay trong
repo, không phải mở thêm tệp cấu hình riêng của từng máy.
