use super::*;

pub(crate) fn draw_app(frame: &mut Frame, app: &mut App, t: f32) {
    let area = frame.area();

    // The page covers the whole screen. The conversation underneath is still
    // arriving — events land in `entries` whatever is on top — so closing the
    // page shows everything that happened while it was open.
    if app.page.is_some() {
        let current = app.header.session.clone();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|since| since.as_secs() as i64)
            .unwrap_or(0);
        let busy = app.busy;
        if let Some(page) = app.page.as_mut() {
            // A question the gate is waiting on is the reader's to answer, and
            // the page says so with `◎` on the session that asked it.
            page.set_waiting(app.approval.is_some());
            let here = sessions_view::Here { id: &current, busy };
            let layout = sessions_view::draw(frame, area, page, here, now, app.hovered);
            app.page_rows = layout.rows;
            app.page_folders = layout.folders;
            app.page_folders_area = layout.folders_area;
            app.page_list = layout.list;
            app.page_preview = layout.preview;
            app.page_preview_text = layout.preview_text;
        }
        // The gate's question is drawn over the page, because a tool blocked on
        // an approval is the one thing on screen that cannot wait: answering it
        // is how the turn the page is browsing around keeps going.
        if let Some((tool, arguments, _, selected)) = app.approval.as_ref() {
            let rows = layout::APPROVAL_ROWS.min(area.height);
            let rect = Rect {
                y: area.bottom().saturating_sub(rows),
                height: rows,
                ..area
            };
            frame.render_widget(Clear, rect);
            frame.render_widget(
                Paragraph::new(approval_lines(
                    tool,
                    arguments,
                    *selected,
                    rect.width as usize,
                    app.lang(),
                ))
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_type(BorderType::Rounded)
                        .border_style(Style::default().fg(Rgb(251, 191, 36).color()))
                        .title(lang::gate::TITLE.of(app.lang())),
                ),
                rect,
            );
        }
        app.sessions_link = None;
        app.ctx_link = None;
        app.model_link = None;
        app.thinking_link = None;
        app.mode_link = None;
        app.cancel_link = None;
        app.jump_link = None;
        app.todo_link = None;
        // The page covers the popup, so the box it was drawn in is not a
        // place a press can land on any more.
        app.palette_link = None;
        app.queue_hits.clear();
        app.plan_hits.clear();
        app.sticky = None;
        return;
    }

    // Four tiers, top to bottom: the transcript, what is running, the composer
    // it feeds, and one line of where you are. The approval panel borrows the
    // composer's slot, so the two never share a frame.
    let status = bottom_bar::loading_lines(
        app.busy,
        &app.status,
        app.busy_elapsed(),
        bottom_bar::spinner_frame(t),
        app.hovered == Some(Hover::CancelRun),
        app.lang(),
    );
    // What waits its turn sits under what is running: the same tier, because
    // both are about the turn and neither belongs to the composer the reader is
    // typing into.
    let strip = app.queue.strip(area.width, app.queue_hovered(), app.lang());
    let strip_rows = strip.len() as u16;
    // The session's plan, on the tier's first rows: the bar counts the steps and
    // names the one in hand, and the checklist a press opens prints all of them.
    // A run with no list gets no rows here, so the frame it draws is the frame it
    // drew before this tier had a plan in it.
    let plan = todo_bar::drawn(
        &app.plan,
        app.hovered == Some(Hover::TodoBar),
        area.width,
        app.lang(),
    );
    let plan_rows = plan.lines.len() as u16;
    // One blank row between the page and whatever the tier says next. The status
    // sits under the last thing the turn wrote, and without the gap the two read
    // as one paragraph; the row is only spent when there is something to
    // separate — and the chip below counts as something, so it never sits against
    // the last line of the page.
    // The chip itself is drawn only while the reader is away from the tail, which
    // is the one state it exists for: at the tail there is nowhere to jump to and
    // no row is spent on saying so.
    let jump = !app.follow;
    let jump_rows = if jump { jump::ROWS } else { 0 };
    let air = u16::from(plan_rows > 0 || !status.is_empty() || !strip.is_empty() || jump);
    // The counts the run is holding, at the right end of the running line. They
    // are read here, before the tier's height is decided, because they can be a
    // row of that tier on their own: a session whose agent wrote a plan while
    // no turn is running draws `todos x/y` on a row no other line claims, and a
    // height that did not count it spent the row the chip is painted on — the
    // chip went missing exactly while a plan was on screen and the reader had
    // scrolled away from the tail. A summary that fits beside the running line
    // adds no row, which is why the idle frame is the one it always was.
    let summary = app.activity.summary(app.lang());
    let loading = with_summary(status, &summary, area.width);
    let loading_rows = (plan_rows + loading.len() as u16 + strip_rows + air + jump_rows).max(1);
    // The gate's question needs its own height, and it is never shown beside
    // the composer, so the slot simply takes whichever of the two is asking.
    let approval = app
        .approval
        .as_ref()
        .map(|(tool, arguments, _, selected)| (tool.clone(), arguments.clone(), *selected));
    // The model dock, when it is open: its own height, decided once here so the
    // slot and the frame it draws into are the same plan.
    let dock = app
        .models
        .as_ref()
        .map(|panel| model_dock_rows(panel, area.width, area.height))
        .or_else(|| {
            app.skills
                .as_ref()
                .map(|panel| skills_dock_rows(panel, area.width, area.height))
        })
        .or_else(|| {
            app.mcp
                .as_ref()
                .map(|panel| mcp_dock_rows(panel, area.width, area.height))
        })
        .or_else(|| {
            app.settings
                .as_ref()
                .map(|panel| settings_dock_rows(panel, area.width, area.height))
        })
        // The plan the agent offered asks for the slot too, and asks last: a dock
        // the reader opened is still theirs to close, and an offer waits.
        .or_else(|| {
            app.plan_offer
                .as_ref()
                .map(|panel| plan_dock_rows(panel, area.width, area.height))
        });
    let input_rows = if approval.is_some() {
        layout::APPROVAL_ROWS
    } else if app.context.is_some() {
        layout::context_rows(area.height, CONTEXT_CONTENT)
    } else if let Some(rows) = dock {
        rows
    } else {
        layout::composer_height(composer_body(&app.input), area.width, area.height)
    };
    let tiers = layout::tiers(area, loading_rows, input_rows);

    // The page: the banner, then the transcript. The last column is only given
    // up to the scrollbar once the page actually overflows, which needs a
    // second pass because dropping that column changes the wrapping.
    // The pulse: a filled square, then a hollow one, four times a second, so a
    // running block breathes without the page moving.
    let pulse = if ((t * 4.0) as u64).is_multiple_of(2) {
        transcript::PULSE_SOLID
    } else {
        transcript::PULSE_HOLLOW
    };
    let mut width = tiers.chat.width as usize;
    let mut banner = banner_lines(app, width, t);
    let mut page = app.transcript(width, pulse);
    if banner.len() + page.lines.len() > tiers.chat.height as usize && width > 8 {
        width -= 1;
        banner = banner_lines(app, width, t);
        page = app.transcript(width, pulse);
    }
    let transcript::Rendered {
        lines: body,
        headers,
        prompts,
    } = page;
    // The pin is chosen from page rows, and the page opens with the banner, so
    // the transcript's own rows move down by however tall it is.
    let banner_len = banner.len();
    let prompts: Vec<transcript::Prompt> = prompts
        .into_iter()
        .map(|prompt| transcript::Prompt {
            first: prompt.first + banner_len,
            last: prompt.last + banner_len,
            ..prompt
        })
        .collect();
    let mut lines = banner;
    lines.extend(body);
    let overflow = lines.len() > tiers.chat.height as usize;

    app.total = lines.len();
    app.viewport = tiers.chat.height as usize;
    let max = app.max_top();
    if app.follow {
        app.top = max;
    } else {
        app.top = app.top.min(max);
        if app.top >= max {
            app.follow = true;
        }
    }
    // Where each block landed on screen, banner offset and scroll included, so
    // a click anywhere in it finds it.
    let height = tiers.chat.height as usize;
    app.headers = headers
        .iter()
        .filter_map(|block| {
            let first = (block.first + banner_len).checked_sub(app.top)?;
            let last = (block.last + banner_len).checked_sub(app.top)?;
            if first >= height {
                return None;
            }
            let last = last.min(height.saturating_sub(1));
            Some((
                tiers.chat.y + first as u16,
                tiers.chat.y + last as u16,
                block.header,
            ))
        })
        .collect();
    // The question over the top of the page, once its own text has gone: only
    // while the reader is scrolled up, and only on a page tall enough to spare
    // the rows it takes.
    let pin = sticky::measure(
        &prompts,
        sticky::Viewport {
            top: app.top,
            height: tiers.chat.height,
            at_tail: app.follow,
            enabled: app.options.sticky_prompt,
        },
    );
    app.prompt_rows = prompts
        .iter()
        .map(|prompt| (prompt.index, prompt.first))
        .collect();
    let pin_lines = pin.map(|pin| {
        let text = app
            .entries
            .get(pin.index)
            .and_then(transcript::Entry::prompt_text)
            .unwrap_or("");
        let steer = pin
            .steer
            .and_then(|at| app.entries.get(at))
            .and_then(transcript::Entry::prompt_text);
        // The page gave up its last column to the scrollbar when it overflowed,
        // which is the only state a pin exists in: the pin takes the same
        // width, or it would paint over the bar the reader is using.
        sticky::lines(text, steer, width as u16)
    });
    let offset = app.top.min(u16::MAX as usize) as u16;
    app.chat_area = tiers.chat;
    app.chat_rows = lines
        .iter()
        .skip(app.top)
        .take(tiers.chat.height as usize)
        .map(line_text)
        .collect();
    frame.render_widget(
        Paragraph::new(lines)
            .style(Style::default().bg(Color::Reset))
            .scroll((offset, 0)),
        tiers.chat,
    );
    // Thin, dim, and only there when there is something to scroll.
    if overflow {
        let mut bar = ScrollbarState::new(app.total)
            .viewport_content_length(app.viewport)
            .position(app.top);
        frame.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .thumb_symbol("▐")
                .track_symbol(Some("│"))
                .begin_symbol(None)
                .end_symbol(None)
                .thumb_style(Style::default().fg(CYAN.color()))
                .track_style(Style::default().fg(RULE.color())),
            tiers.chat,
            &mut bar,
        );
    }

    // The pin is painted over the page, never inserted into it: opening and
    // closing it must not move the answer underneath. It is cleared first, so a
    // shorter pin row cannot let the text behind it through.
    app.sticky = None;
    if let (Some(pin), Some(pin_lines)) = (pin, pin_lines) {
        let shown = usize::from(pin.shown).min(pin_lines.len());
        let hidden = pin_lines.len().saturating_sub(shown);
        let rect = Rect {
            width: width as u16,
            height: shown as u16,
            ..tiers.chat
        };
        if rect.height > 0 {
            frame.render_widget(Clear, rect);
            let mut visible: Vec<Line<'static>> = pin_lines.into_iter().skip(hidden).collect();
            if app.hovered == Some(Hover::Pin) {
                // The pin is a link back to the prompt it replaces, so it takes
                // the tint a link takes — the arrow keeping the accent.
                for line in visible.iter_mut() {
                    for (index, span) in line.spans.iter_mut().enumerate() {
                        span.style = if index == 0 {
                            mouse::hover_accent()
                        } else {
                            mouse::hover_style()
                        };
                    }
                }
            }
            frame.render_widget(
                Paragraph::new(visible.clone()).style(Style::default().bg(Color::Reset)),
                rect,
            );
            // A drag copies what the frame shows, so the pin's own rows stand
            // in for the ones it covers.
            for (row, line) in visible.iter().enumerate() {
                if let Some(slot) = app.chat_rows.get_mut(row) {
                    *slot = line_text(line);
                }
            }
            app.sticky = Some((pin.index, rect));
        }
    }

    // The palette sits over the bottom of the page, so opening it never
    // reflows the transcript the reader is looking at.
    //
    // The box is a target the moment it is painted: a press on one of its rows
    // is a press on that row. It is worked out and painted in one place, because
    // a rectangle kept from a box that was measured differently would be a row a
    // reader aims at and misses.
    app.palette_link = None;
    let popup = app.palette.as_ref().and_then(|open| {
        let view = open.view();
        let rows = (view.rows.len() as u16).saturating_add(2);
        if view.rows.is_empty() || rows < 3 || tiers.chat.height < rows {
            return None;
        }
        let area = Rect {
            y: tiers.chat.y + tiers.chat.height - rows,
            height: rows,
            ..tiers.chat
        };
        Some((palette_view::block(&view, area), area))
    });
    if let Some((lines, area)) = popup {
        frame.render_widget(Paragraph::new(lines), area);
        app.palette_link = Some(area);
    }

    // The loading tier: nothing at all while idle, so the line stays quiet —
    // and at its right end, the counts read above, before the tier's own height
    // was decided.
    app.cancel_link = None;
    // The plan first, on the rows the tier opens with: it is the session's, out of
    // the same tier's arithmetic as the three things below it, so the running
    // line, the queue and the chip keep the rows and the order they had.
    app.todo_link = None;
    if plan_rows > 0 {
        // A frame too short for its own tiers gives rows back to the transcript
        // first, so the bar takes what is left and the checklist the rest: the
        // bar is what a press reaches, so it is painted before its items.
        let room = tiers.loading.bottom().saturating_sub(tiers.loading.y + air);
        let shown = plan_rows.min(room);
        if shown > 0 {
            frame.render_widget(
                Paragraph::new(
                    plan.lines
                        .into_iter()
                        .take(shown as usize)
                        .collect::<Vec<_>>(),
                ),
                Rect {
                    y: tiers.loading.y + air,
                    height: shown,
                    ..tiers.loading
                },
            );
            // The bar's own cells are the target, never the whole row: a press to
            // the right of its words is a press on nothing. A frame narrower than
            // the words gives a narrower target, not a wider frame.
            let width = plan.width.min(tiers.loading.width);
            if width > 0 {
                app.todo_link = Some(Rect::new(tiers.loading.x, tiers.loading.y + air, width, 1));
            }
        }
    }
    let top = tiers.loading.y + air + plan_rows;
    if !loading.is_empty() {
        frame.render_widget(
            Paragraph::new(loading.clone()),
            Rect {
                y: top,
                height: loading.len() as u16,
                ..tiers.loading
            },
        );
        // The stop button is a target, and its cells are read back from the line
        // that was drawn rather than measured a second time: a longer status or
        // a clock that reached three digits moves the word, and the target moves
        // with it.
        app.cancel_link = stop_cell(&loading[0], app.lang()).map(|(x, width)| Rect {
            x: tiers.loading.x + x,
            y: top,
            width,
            height: 1,
        });
    }
    // The queue, under the running line: what was typed and is waiting, and the
    // two buttons that spend it. A button's cells come from the same layout that
    // drew them, so a press cannot land one column off the word it is under.
    app.queue_hits.clear();
    if !strip.is_empty() {
        let queue_top = top + loading.len() as u16;
        frame.render_widget(
            Paragraph::new(strip),
            Rect {
                y: queue_top,
                height: strip_rows,
                ..tiers.loading
            },
        );
        for (slot, row, column, width) in app.queue.slots(area.width, app.lang()) {
            app.queue_hits.push((
                Rect {
                    x: tiers.loading.x + column,
                    y: queue_top + row,
                    width,
                    height: 1,
                },
                slot,
            ));
        }
    }

    // The chip back to the tail, on the tier's last row: the composer's own rule
    // starts the row below it, so it reads as a control for the box rather than
    // as a line of the page. The row is only painted when nothing else was drawn
    // on it — a frame too short for its own tiers gives rows back to the
    // transcript first, and the chip is the one thing here that can wait a frame.
    // Where its cells are is `jump::chip`'s to say: one answer is painted and
    // stored, so a press lands on the words the reader was shown.
    app.jump_link = None;
    if jump {
        let row = tiers.loading.bottom().saturating_sub(1);
        if row >= top + loading.len() as u16 + strip_rows {
            let hovered = app.hovered == Some(Hover::JumpToBottom);
            if let Some((area, line)) = jump::chip(tiers.loading, row, hovered) {
                frame.render_widget(Paragraph::new(line), area);
                app.jump_link = Some(area);
            }
        }
    }

    app.model_link = None;
    app.thinking_link = None;
    app.mode_link = None;
    // A gate question takes the slot from the plan panel, so the panel's answer
    // areas are not on screen this frame and no press may land on them.
    if approval.is_some() {
        app.plan_hits.clear();
    }
    if let Some((tool, arguments, selected)) = &approval {
        let panel = Paragraph::new(approval_lines(
            tool,
            arguments,
            *selected,
            tiers.input.width as usize,
            app.lang(),
        ))
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(Rgb(251, 191, 36).color()))
                .title(lang::gate::TITLE.of(app.lang())),
        );
        frame.render_widget(panel, tiers.input);
    } else if let Some(breakdown) = app.context {
        // The panel borrows the composer's slot for the same reason the gate's
        // question does: one row of the frame, one thing asking for it. It is
        // the full width there, which is the point of docking it — a breakdown
        // read across the terminal says more at a glance than a box in the
        // middle of it.
        draw_context_dock(frame, &breakdown, tiers.input, app);
    } else if app.models.is_some() {
        // The model panel docks where the composer would be, for the same
        // reason `/context` does: one slot, one thing asking for it, the full
        // width of the terminal.
        draw_model_dock(frame, tiers.input, app);
    } else if app.skills.is_some() {
        // The skills dock takes the same slot, on the same terms.
        draw_skills_dock(frame, tiers.input, app);
    } else if app.mcp.is_some() {
        // And the MCP dock after it, which is the same table one crate over.
        draw_mcp_dock(frame, tiers.input, app);
    } else if app.settings.is_some() {
        // And the settings dock, which is four rows of the same table.
        draw_settings_dock(frame, tiers.input, app);
    } else if app.plan_offer.is_some() {
        // And the plan the agent offered, which is the one thing in this slot that
        // is asking the reader a question rather than showing them an answer.
        draw_plan_dock(frame, tiers.input, app);
    } else {
        let links = draw_composer(frame, app, tiers.input, t);
        app.model_link = links.model;
        app.thinking_link = links.thinking;
        app.mode_link = links.mode;
    }

    // Footer: the right half first, because it is the part that must not be
    // clipped; the left takes whatever is left of the row.
    // The gauge measures the last request against the window the binary
    // settled on — four tiers, most reliable first — because that is the window
    // compaction measures the conversation against too. A run whose window
    // nobody knows has no window to measure, and a bar over a guessed limit
    // would read like a measurement.
    let window = match (app.options.context_limit, app.last_usage) {
        (0, _) => Window::Unknown,
        (limit, None) => Window::Unmeasured(limit),
        (limit, Some((input, output))) => Window::Measured {
            used: input + output,
            limit,
        },
    };
    let footer = bottom_bar::footer(
        &FooterInput {
            cwd: &app.header.cwd,
            branch: &app.header.branch,
            lang: app.lang(),
            window,
            sessions: true,
            hover_sessions: app.hovered == Some(Hover::SessionsLink),
            hover_gauge: app.hovered == Some(Hover::Gauge),
        },
        tiers.bottom.width,
    );
    let right_width =
        bottom_bar::width_of(&footer.right.spans).min(tiers.bottom.width as usize) as u16;
    frame.render_widget(
        Paragraph::new(bottom_bar::clip_line(&footer.right, right_width as usize))
            .alignment(Alignment::Right)
            .style(Style::default().bg(Color::Reset)),
        tiers.bottom,
    );
    // The cell between the halves only exists while both carry something, so a
    // footer with no gauge gets the whole row for its path instead of losing a
    // column and an ellipsis to a separator nobody paints.
    let left_width = tiers
        .bottom
        .width
        .saturating_sub(right_width + u16::from(right_width > 0));
    frame.render_widget(
        Paragraph::new(bottom_bar::clip_line(&footer.left, left_width as usize))
            .style(Style::default().bg(Color::Reset)),
        Rect {
            width: left_width,
            ..tiers.bottom
        },
    );
    // The hint is a link, and only the columns it was given are: a click
    // anywhere else on the row is not a click on sessions.
    app.sessions_link = (footer.sessions_width > 0 && footer.sessions_width <= tiers.bottom.width)
        .then_some(Rect {
            width: footer.sessions_width,
            ..tiers.bottom
        });
    // The gauge is the second link on the row, and only its own columns are:
    // a click on the path beside it is still a click on nothing.
    app.ctx_link =
        (footer.ctx_width > 0 && footer.ctx_width <= tiers.bottom.width).then_some(Rect {
            x: tiers.bottom.x + tiers.bottom.width - footer.ctx_width,
            width: footer.ctx_width,
            ..tiers.bottom
        });

    // What a click is answered against. The regions are filled from the frame
    // that was just drawn, so they can never describe a stale layout, and the
    // selection is painted over the finished page so it reads on top of it.
    app.regions.clear();
    app.regions.register(tiers.chat, Target::Chat);
    app.regions.register(
        tiers.input,
        if approval.is_some() {
            Target::Approval
        } else {
            Target::Composer
        },
    );
    // The popup again, last, so it wins over the transcript it covers: the cell
    // a press lands on is a row of the list, not the block underneath it.
    if let Some(area) = app.palette_link {
        app.regions.register(area, Target::Completion);
    }
    if let Some(selection) = &app.selection {
        // A click is not a selection: one highlighted cell after a plain press
        // would read as a stuck cursor.
        if !selection.collapsed() {
            selection.paint(frame.buffer_mut(), tiers.chat);
        }
    }
}
