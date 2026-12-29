use super::*;

/// The `/context` dock's content: the title, the mark, the bar, six legend rows
/// and the keys — eleven rows of panel, plus the one row of padding the frame
/// spends at each end. `layout::context_rows` counts the border itself, so this
/// is what the panel gets to draw in.
pub(crate) const CONTEXT_CONTENT: u16 = 11 + 2;

/// The `/context` dock: the row above the footer, the full width of the
/// terminal, where the composer would otherwise be.
///
/// It is a dock rather than a floating box because the bar is the thing worth
/// reading: six stretches of colour across 120 columns tell a reader where the
/// window went faster than the same bar squeezed into the middle.
/// A dock's frame on each axis: the border, then a row (or column) of air.
///
/// Both docks stand in the same slot for the same reason — one row of the frame,
/// one thing asking for it — so they are built the same way: a plain border on
/// all four sides, one row and one column of padding inside it, and no title on
/// the border, because `/context` and "Select Model" are written inside the frame
/// in the accent where the reader is already looking.
///
/// The model panel adds its own one column of gutter inside this padding — the
/// column the chosen row's band starts on — so its words stand two columns in
/// where `/context`'s stand one. Everything else about the two frames is the same
/// arithmetic on the same slot.
const DOCK_FRAME: u16 = 4;

/// A dock's frame, drawn and cleared, and the box left inside it.
///
/// The box is the border's inside less one row at each end and one column at each
/// side, which is what both panels are handed: an inside box shrunk by four on
/// each axis. A dock too narrow or too short for the frame comes back empty, and
/// the caller draws nothing rather than into a row it does not have.
fn dock_frame(frame: &mut Frame, area: Rect) -> Rect {
    frame.render_widget(Clear, area);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Plain)
        .border_style(Style::default().fg(CYAN.color()));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    Rect {
        x: inner.x.saturating_add(1),
        y: inner.y.saturating_add(1),
        width: inner.width.saturating_sub(2),
        height: inner.height.saturating_sub(2),
    }
}

/// The `/context` dock: the row above the footer, the full width of the
/// terminal, where the composer would otherwise be.
///
/// It is a dock rather than a floating box because the bar is the thing worth
/// reading: six stretches of colour across 120 columns tell a reader where the
/// window went faster than the same bar squeezed into the middle.
///
/// The panel owns what is inside — the title, the mark, the bar, the legend and
/// the foot — and this gives it the same frame the model dock wears and nothing
/// else. The foot is the one thing in it that answers a click, so its cells are
/// kept from this frame for the next pointer event.
pub(crate) fn draw_context_dock(
    frame: &mut Frame,
    breakdown: &ContextBreakdown,
    area: Rect,
    app: &mut App,
) {
    if area.height < 3 || area.width < 8 {
        app.context_hits.clear();
        return;
    }
    let body = dock_frame(frame, area);
    if body.width == 0 || body.height == 0 {
        app.context_hits.clear();
        return;
    }
    let hovered = app.hovered == Some(Hover::ContextClose);
    frame.render_widget(
        Paragraph::new(context_panel::panel_hovered(
            breakdown,
            body.width,
            body.height,
            hovered,
            app.lang(),
        ))
        .style(Style::default().bg(Color::Reset)),
        body,
    );
    app.context_hits = context_panel::footer_hits(breakdown, body.width, body.height, app.lang())
        .into_iter()
        .filter(|hit| hit.act == context_panel::Act::Close)
        .map(|hit| {
            Rect::new(
                body.x.saturating_add(hit.column),
                body.y.saturating_add(hit.row),
                hit.width,
                1,
            )
        })
        .collect();
}

/// The room a dock may take out of a frame `height` tall: everything above the
/// footer and the composer's own row, and never less than a frame and a row.
fn dock_room(height: u16) -> u16 {
    height.saturating_sub(layout::FOOTER_ROWS + 1).max(3)
}

/// How many rows a dock asks for, having been told what its panel draws into the
/// room it would earn.
///
/// Two passes, because the dock is only as tall as what it holds and what it
/// holds depends on how tall it is: the first asks the panel how many rows it
/// would like, the second — in [`draw_model_dock`] and [`draw_skills_dock`] —
/// draws into the room that answer earned. The room is the same one the
/// `/context` dock takes, so neither can push the footer off the screen, and the
/// arithmetic here is the same [`dock_frame`] runs, so the row the panel counted
/// is the row it gets.
fn dock_rows(width: u16, height: u16, wanted: impl Fn(u16, u16) -> usize) -> u16 {
    let room = dock_room(height);
    let inside = width.saturating_sub(DOCK_FRAME);
    let content = room.saturating_sub(DOCK_FRAME);
    (wanted(inside, content) as u16 + DOCK_FRAME).min(room)
}

/// How many rows the `/model` dock asks for, out of a frame `height` tall.
pub(crate) fn model_dock_rows(panel: &model_panel::Panel, width: u16, height: u16) -> u16 {
    dock_rows(width, height, |inside, content| {
        model_panel::lines(&panel.view(), inside, content).len()
    })
}

/// How many rows the `/skills` dock asks for, on the same terms.
pub(crate) fn skills_dock_rows(panel: &skills_panel::Panel, width: u16, height: u16) -> u16 {
    dock_rows(width, height, |inside, content| {
        skills_panel::lines(&panel.view(), inside, content).len()
    })
}

/// How many rows the `/mcp` dock asks for, on the same terms as the other two.
pub(crate) fn mcp_dock_rows(panel: &mcp_panel::Panel, width: u16, height: u16) -> u16 {
    dock_rows(width, height, |inside, content| {
        mcp_panel::lines(&panel.view(), inside, content).len()
    })
}

/// How many rows the `/settings` dock asks for, on the same terms as the other three.
pub(crate) fn settings_dock_rows(panel: &settings_panel::Panel, width: u16, height: u16) -> u16 {
    dock_rows(width, height, |inside, content| {
        settings_panel::lines(&panel.view(), inside, content).len()
    })
}

/// How many rows the plan panel asks for, on the same terms again: the plan is a
/// reading of unknown length, so it says how many rows it would draw into the room
/// it would earn and takes the smaller of that and the dock's ceiling.
pub(crate) fn plan_dock_rows(panel: &plan_panel::Panel, width: u16, height: u16) -> u16 {
    dock_rows(width, height, |inside, content| {
        plan_panel::lines(&panel.view(), inside, content).len()
    })
}

/// The model dock: the row above the footer, the full width of the terminal,
/// where the composer would otherwise be.
///
/// The panel owns what is inside — the title, the list or the form, the note and
/// the keys — and this gives it a thin frame and nothing else: the panel says its
/// own name once, at the top, so the border does not say it again. The rows, the
/// buttons of the foot and the cells of the form all come from the same function
/// that cut the rows to size, so a click can only land where the frame drew.
pub(crate) fn draw_model_dock(frame: &mut Frame, area: Rect, app: &mut App) {
    if area.height < 3 || area.width < 8 {
        app.model_rows.clear();
        app.model_hits.clear();
        return;
    }
    let body = dock_frame(frame, area);
    if body.width == 0 || body.height == 0 {
        app.model_rows.clear();
        app.model_hits.clear();
        return;
    }
    // The pointer's target is an index into the panel's own hit list, which is
    // what lets the panel tint exactly one button and nothing beside it.
    let hovered = match app.hovered {
        Some(Hover::PanelKey(at)) => Some(at as usize),
        _ => None,
    };
    let mut rows: Vec<(u16, model_panel::Hit)> = Vec::new();
    let mut hits: Vec<(Rect, model_panel::Act)> = Vec::new();
    if let Some(panel) = app.models.as_ref() {
        let view = panel.view();
        rows = model_panel::rows_at(&view, body.width, body.height, body.y);
        hits = model_panel::hits(&view, body.width, body.height)
            .into_iter()
            .map(|press| {
                (
                    Rect::new(
                        body.x.saturating_add(press.column),
                        body.y.saturating_add(press.row),
                        press.width,
                        1,
                    ),
                    press.act,
                )
            })
            .collect();
        frame.render_widget(
            Paragraph::new(model_panel::lines_hovered(
                &view,
                body.width,
                body.height,
                hovered,
            ))
            .style(Style::default().bg(Color::Reset)),
            body,
        );
    }
    app.model_rows = rows;
    app.model_hits = hits;
}

/// The skills dock: the row above the footer, the full width of the terminal,
/// where the composer would otherwise be.
///
/// The panel owns what is inside — the count and what it costs, the filter, the
/// rows and their `●`/`○`, the note and the keys — and this gives it the same
/// thin frame the other two docks wear and nothing else, because the panel says
/// its own name once, at the top.
///
/// The foot is the one part a click target cannot carry on its own: its six
/// buttons share a row, and a [`skills_panel::Hit::Foot`] carries only its index.
/// So the row comes from [`skills_panel::hits`] and the columns from
/// [`skills_panel::foot_columns`], read together into one rectangle per button,
/// and the mark's own column is kept for the clicks that skip the choosing press.
pub(crate) fn draw_skills_dock(frame: &mut Frame, area: Rect, app: &mut App) {
    if area.height < 3 || area.width < 8 {
        app.skill_rows.clear();
        app.skills_hits.clear();
        app.skills_mark = None;
        return;
    }
    let body = dock_frame(frame, area);
    if body.width == 0 || body.height == 0 {
        app.skill_rows.clear();
        app.skills_hits.clear();
        app.skills_mark = None;
        return;
    }
    let hovered = match app.hovered {
        Some(Hover::SkillsKey(at)) => Some(at as usize),
        _ => None,
    };
    let mut rows: Vec<(u16, skills_panel::Hit)> = Vec::new();
    let mut hits: Vec<(Rect, skills_panel::Act)> = Vec::new();
    let mut mark = None;
    if let Some(panel) = app.skills.as_ref() {
        let view = panel.view();
        rows = skills_panel::hits(&view, body.width, body.height, body.y);
        let acts = skills_panel::footer_acts(&view);
        let columns = skills_panel::foot_columns(&view, body.width, body.height);
        hits = rows
            .iter()
            .filter_map(|(row, hit)| match hit {
                skills_panel::Hit::Foot(index) => {
                    let at = *index as usize;
                    // The button was drawn, so it has cells; one the frame cut
                    // off whole is not here at all.
                    let (column, width) = *columns.get(at)?;
                    Some((
                        Rect::new(body.x.saturating_add(column), *row, width, 1),
                        *acts.get(at)?,
                    ))
                }
                skills_panel::Hit::Row(_) => None,
            })
            .collect();
        // Only a list with rows has a mark column to press.
        if rows
            .iter()
            .any(|(_, hit)| matches!(hit, skills_panel::Hit::Row(_)))
        {
            mark = Some(body.x.saturating_add(skills_panel::MARK_COLUMN));
        }
        frame.render_widget(
            Paragraph::new(skills_panel::lines_hovered(
                &view,
                body.width,
                body.height,
                hovered,
            ))
            .style(Style::default().bg(Color::Reset)),
            body,
        );
        // The bar goes over the paragraph rather than inside it, so the rows can be
        // one rectangle wide and still leave the reader a column that says how much
        // of the list is off screen. The panel says where it goes and how tall it
        // is; the widget says what it looks like, which is the thin dim bar the
        // transcript already uses for the same reading.
        if let Some(scroll) = skills_panel::scroll(&view, body.width, body.height) {
            let track = Rect::new(
                body.x.saturating_add(scroll.column),
                body.y.saturating_add(scroll.row),
                1,
                scroll.height,
            );
            let mut bar = ScrollbarState::new(scroll.content)
                .viewport_content_length(scroll.viewport)
                .position(scroll.position);
            frame.render_stateful_widget(
                Scrollbar::new(ScrollbarOrientation::VerticalRight)
                    .thumb_symbol("▐")
                    .track_symbol(Some("│"))
                    .begin_symbol(None)
                    .end_symbol(None)
                    .thumb_style(Style::default().fg(CYAN.color()))
                    .track_style(Style::default().fg(RULE.color())),
                track,
                &mut bar,
            );
        }
    }
    app.skill_rows = rows;
    app.skills_hits = hits;
    app.skills_mark = mark;
}

/// The MCP dock: the row above the footer, the full width of the terminal, where
/// the composer would otherwise be.
///
/// The panel owns what is inside — the count of servers and tools, the rows with
/// their `[x]`/`[ ]`, the two rows about the chosen server, the note and the keys —
/// and this gives it the same thin frame the other three docks wear and nothing
/// else, because the panel says its own name once, at the top.
///
/// The foot is the one part a click target cannot carry on its own: its five
/// buttons share a row, and a [`mcp_panel::Hit::Foot`] carries only its index. So
/// the row comes from [`mcp_panel::hits`] and the columns from
/// [`mcp_panel::foot_columns`], read together into one rectangle per button, and
/// the mark's own column is kept for the clicks that skip the choosing press.
pub(crate) fn draw_mcp_dock(frame: &mut Frame, area: Rect, app: &mut App) {
    if area.height < 3 || area.width < 8 {
        app.mcp_rows.clear();
        app.mcp_hits.clear();
        app.mcp_mark = None;
        return;
    }
    let body = dock_frame(frame, area);
    if body.width == 0 || body.height == 0 {
        app.mcp_rows.clear();
        app.mcp_hits.clear();
        app.mcp_mark = None;
        return;
    }
    let hovered = match app.hovered {
        Some(Hover::McpKey(at)) => Some(at as usize),
        _ => None,
    };
    let mut rows: Vec<(u16, mcp_panel::Hit)> = Vec::new();
    let mut hits: Vec<(Rect, mcp_panel::Act)> = Vec::new();
    let mut mark = None;
    if let Some(panel) = app.mcp.as_ref() {
        let view = panel.view();
        rows = mcp_panel::hits(&view, body.width, body.height, body.y);
        let acts = mcp_panel::footer_acts(&view);
        let columns = mcp_panel::foot_columns(&view, body.width, body.height);
        hits = rows
            .iter()
            .filter_map(|(row, hit)| match hit {
                mcp_panel::Hit::Foot(index) => {
                    let at = *index as usize;
                    // The button was drawn, so it has cells; one the frame cut off
                    // whole is not here at all.
                    let (column, width) = *columns.get(at)?;
                    Some((
                        Rect::new(body.x.saturating_add(column), *row, width, 1),
                        *acts.get(at)?,
                    ))
                }
                mcp_panel::Hit::Row(_) => None,
            })
            .collect();
        // Only a list with rows has a mark column to press.
        if rows
            .iter()
            .any(|(_, hit)| matches!(hit, mcp_panel::Hit::Row(_)))
        {
            mark = Some(body.x.saturating_add(mcp_panel::MARK_COLUMN));
        }
        frame.render_widget(
            Paragraph::new(mcp_panel::lines_hovered(
                &view,
                body.width,
                body.height,
                hovered,
            ))
            .style(Style::default().bg(Color::Reset)),
            body,
        );
        // The bar goes over the paragraph rather than inside it, so the rows can be
        // one rectangle wide and still leave the reader a column that says how much
        // of the list is off screen: the same thin dim bar the skills dock draws.
        if let Some(scroll) = mcp_panel::scroll(&view, body.width, body.height) {
            let track = Rect::new(
                body.x.saturating_add(scroll.column),
                body.y.saturating_add(scroll.row),
                1,
                scroll.height,
            );
            let mut bar = ScrollbarState::new(scroll.content)
                .viewport_content_length(scroll.viewport)
                .position(scroll.position);
            frame.render_stateful_widget(
                Scrollbar::new(ScrollbarOrientation::VerticalRight)
                    .thumb_symbol("▐")
                    .track_symbol(Some("│"))
                    .begin_symbol(None)
                    .end_symbol(None)
                    .thumb_style(Style::default().fg(CYAN.color()))
                    .track_style(Style::default().fg(RULE.color())),
                track,
                &mut bar,
            );
        }
    }
    app.mcp_rows = rows;
    app.mcp_hits = hits;
    app.mcp_mark = mark;
}

/// The settings dock: the row above the footer, the full width of the terminal,
/// where the composer would otherwise be.
///
/// The panel owns what is inside — its title, the four rows with their values, the
/// sentence about the chosen one, the note and the keys — and this gives it the same
/// thin frame the other three docks wear and nothing else, because the panel says its
/// own name once, at the top.
///
/// The foot is the one part a click target cannot carry on its own: its four buttons
/// share a row, and a [`settings_panel::Hit::Foot`] carries only its index. So the row
/// comes from [`settings_panel::hits`] and the columns from
/// [`settings_panel::foot_columns`], read together into one rectangle per button.
pub(crate) fn draw_settings_dock(frame: &mut Frame, area: Rect, app: &mut App) {
    if area.height < 3 || area.width < 8 {
        app.settings_rows.clear();
        app.settings_hits.clear();
        return;
    }
    let body = dock_frame(frame, area);
    if body.width == 0 || body.height == 0 {
        app.settings_rows.clear();
        app.settings_hits.clear();
        return;
    }
    let hovered = match app.hovered {
        Some(Hover::SettingsKey(at)) => Some(at as usize),
        _ => None,
    };
    let mut rows: Vec<(u16, settings_panel::Hit)> = Vec::new();
    let mut hits: Vec<(Rect, settings_panel::Act)> = Vec::new();
    if let Some(panel) = app.settings.as_ref() {
        let view = panel.view();
        rows = settings_panel::hits(&view, body.width, body.height, body.y);
        let acts = settings_panel::footer_acts(&view);
        let columns = settings_panel::foot_columns(&view, body.width, body.height);
        hits = rows
            .iter()
            .filter_map(|(row, hit)| match hit {
                settings_panel::Hit::Foot(index) => {
                    let at = *index as usize;
                    // The button was drawn, so it has cells; one the frame cut off
                    // whole is not here at all.
                    let (column, width) = *columns.get(at)?;
                    Some((
                        Rect::new(body.x.saturating_add(column), *row, width, 1),
                        *acts.get(at)?,
                    ))
                }
                settings_panel::Hit::Row(_) => None,
            })
            .collect();
        frame.render_widget(
            Paragraph::new(settings_panel::lines_hovered(
                &view,
                body.width,
                body.height,
                hovered,
            ))
            .style(Style::default().bg(Color::Reset)),
            body,
        );
        // The bar goes over the paragraph rather than inside it, so the rows can be one
        // rectangle wide and still leave the reader a column that says how much of the
        // list is off screen. Four rows usually fit, and a list that fits draws no bar
        // at all; a terminal too short for them gets the same thin dim bar the other
        // docks draw.
        if let Some(scroll) = settings_panel::scroll(&view, body.width, body.height) {
            let track = Rect::new(
                body.x.saturating_add(scroll.column),
                body.y.saturating_add(scroll.row),
                1,
                scroll.height,
            );
            let mut bar = ScrollbarState::new(scroll.content)
                .viewport_content_length(scroll.viewport)
                .position(scroll.position);
            frame.render_stateful_widget(
                Scrollbar::new(ScrollbarOrientation::VerticalRight)
                    .thumb_symbol("▐")
                    .track_symbol(Some("│"))
                    .begin_symbol(None)
                    .end_symbol(None)
                    .thumb_style(Style::default().fg(CYAN.color()))
                    .track_style(Style::default().fg(RULE.color())),
                track,
                &mut bar,
            );
        }
    }
    app.settings_rows = rows;
    app.settings_hits = hits;
}

/// The plan panel: the row above the footer, the full width of the terminal, where
/// the composer would otherwise be.
///
/// It wears the same thin frame the other docks wear, for the same reason: one slot,
/// one thing asking for it, and the panel says its own name once at the top rather
/// than the border saying it again. The plan's words and its steps are a reading;
/// the three answers on the foot are the only cells that answer a press.
///
/// Landing, drawing and the answer areas are one function — [`plan_panel::drawn`] —
/// so the cells a press lands on are the cells the words were painted in, whatever
/// the plan's length or the width of the frame did to the columns.
pub(crate) fn draw_plan_dock(frame: &mut Frame, area: Rect, app: &mut App) {
    if area.height < 3 || area.width < 8 {
        app.plan_hits.clear();
        return;
    }
    let body = dock_frame(frame, area);
    if body.width == 0 || body.height == 0 {
        app.plan_hits.clear();
        return;
    }
    let hovered = match app.hovered {
        Some(Hover::PlanKey(at)) => Some(at as usize),
        _ => None,
    };
    let mut cells: Vec<(Rect, plan_panel::Act)> = Vec::new();
    if let Some(panel) = app.plan_offer.as_ref() {
        let drawn = plan_panel::drawn(&panel.view(), body, hovered);
        cells = drawn.cells;
        frame.render_widget(
            Paragraph::new(drawn.lines).style(Style::default().bg(Color::Reset)),
            body,
        );
    }
    app.plan_hits = cells;
}
