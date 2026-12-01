use kelpmux::{
    model::{Kind, Status},
    native::{
        engine::Terminal,
        input::Router,
        protocol::*,
        render::{compose, terminal_diff},
        ui::AgentFilter,
        workspace::{GRIDS, Workspace, dialog_bounds, grid_cards},
    },
};
use std::collections::BTreeMap;
fn workspace(size: (u16, u16), shape: (u8, u8)) -> Workspace {
    let mut ws = Workspace::new(size.0, size.1).unwrap();
    ws.ui.notification_run = "test-run".into();
    ws.panes = (1..=u64::from(shape.0) * u64::from(shape.1))
        .map(|id| Tab {
            info: PaneInfo {
                id,
                title: format!("agent 界 {id}"),
                ..Default::default()
            },
            number: id as usize,
            palette: id as u8,
            parked: false,
        })
        .collect();
    ws.active = 1;
    ws.apply(&Action::Grid {
        cols: shape.0,
        rows: shape.1,
    })
    .unwrap();
    ws
}
fn frame(ws: &Workspace) -> Frame {
    compose(ws, &BTreeMap::new(), true, None, 0)
}
#[test]
fn grid_toggle_is_first_and_config_second_in_both_toolbars() {
    for tabs in [false, true] {
        let mut ws = workspace((120, 40), (2, 1));
        if tabs {
            ws.apply(&Action::Read(1)).unwrap();
        }
        let f = frame(&ws);
        let [config, mode, ..] = f.controls();
        assert_eq!(mode.x, 0);
        assert_eq!(config.x, mode.cols);
    }
}
fn actions(messages: Vec<UiMessage>) -> Vec<Action> {
    messages
        .into_iter()
        .map(|m| match m {
            UiMessage::Action(action) => action,
            _ => panic!("input leaked into application"),
        })
        .collect()
}
fn click(point: Point) -> InputEvent {
    InputEvent::Mouse(MouseEvent {
        position: point,
        kind: MouseKind::Press,
        button: 0,
        shift: false,
        alt: false,
        ctrl: false,
    })
}
#[test]
fn history_and_agents_buttons_share_click_geometry_and_restore_shortcut() {
    for tabs in [false, true] {
        let mut ws = workspace((120, 40), (2, 1));
        ws.panes[0].kind = Some(Kind::Codex);
        ws.panes[1].kind = Some(Kind::Claude);
        ws.apply(&Action::Park(2)).unwrap();
        if tabs {
            ws.apply(&Action::Select(1)).unwrap();
        }
        let f = frame(&ws);
        for (rect, expected) in f
            .history_controls()
            .into_iter()
            .zip([Action::Recovery, Action::Agents(AgentFilter::All)])
        {
            assert!(rect.cols > 0 && rect.x + rect.cols <= f.cols);
            assert_eq!(
                actions(Router::default().route(
                    click(Point {
                        x: rect.x,
                        y: rect.y
                    }),
                    &f
                )),
                vec![expected]
            );
        }
        assert_eq!(
            actions(Router::default().route(InputEvent::Bytes(b"\x02z".to_vec()), &f)),
            vec![Action::ReopenLast]
        );
        assert_eq!(
            actions(Router::default().route(InputEvent::Bytes(b"\x02g".to_vec()), &f)),
            vec![Action::CloseReading]
        );
        ws.apply(&Action::Agents(AgentFilter::All)).unwrap();
        assert_eq!(ws.dialog_entries(), vec![1, 2]);
        let agents = frame(&ws);
        let text = agents
            .cells
            .iter()
            .map(|c| c.text.as_str())
            .collect::<String>();
        assert!(text.contains("Parked #2") && text.contains("claude"));
    }
}
#[test]
fn enhanced_enter_prefix_and_releases_route_without_leaking_mux_commands() {
    let mut ws = workspace((120, 40), (1, 1));
    ws.apply(&Action::Select(1)).unwrap();
    let mut f = frame(&ws);
    for wire in [b"\x1b[13;2u".as_slice(), b"\x1b[27;2;13~".as_slice()] {
        let mut decoder = kelpmux::native::input::Decoder::default();
        let mut router = Router::default();
        let output: Vec<_> = wire
            .iter()
            .flat_map(|b| decoder.feed(&[*b]))
            .flat_map(|e| router.route(e, &f))
            .collect();
        assert!(matches!(&output[..], [UiMessage::Input(bytes)] if bytes == b"\n"));
    }
    f.panes[0].modes.keyboard_flags = 3;
    let mut router = Router::default();
    assert!(
        matches!(&router.route(InputEvent::Bytes(b"\x1b[13;2u".to_vec()), &f)[..], [UiMessage::Input(bytes)] if bytes == b"\x1b[13;2u")
    );
    assert_eq!(
        actions(router.route(
            InputEvent::Bytes(b"\x1b[98;5u\x1b[98;5:3u\x1b[102u\x1b[102;1:3u".to_vec()),
            &f
        )),
        vec![Action::Fullscreen(1)]
    );
    assert!(
        matches!(&router.route(InputEvent::Bytes(b"\x1b[13u".to_vec()), &f)[..], [UiMessage::Input(bytes)] if bytes == b"\x1b[13u")
    );
    let paste = b"\x1b[13;2u\x02f".to_vec();
    assert!(
        matches!(&router.route(InputEvent::Paste(paste.clone()), &f)[..], [UiMessage::Paste(bytes)] if bytes == &paste)
    );
}

#[test]
fn sidebar_new_follows_tabs_and_parked_stays_at_bottom_with_contextual_headers() {
    use kelpmux::native::{
        input::help_bounds,
        ui::{DialogKind, TabPosition},
        workspace::{TabTarget, close_buttons, dialog_bounds_for, tab_targets},
    };
    let mut ws = workspace((120, 40), (2, 1));
    ws.ui.config.tab_position = TabPosition::Left;
    ws.apply(&Action::Select(1)).unwrap();
    let f = frame(&ws);
    let targets = tab_targets(f.cols, f.rows, &f.ui.config, 2, 0, 0);
    let new = targets
        .iter()
        .find(|(t, _)| *t == TabTarget::New)
        .unwrap()
        .1;
    let parked = targets
        .iter()
        .find(|(t, _)| *t == TabTarget::Parked)
        .unwrap()
        .1;
    assert_eq!((new.rows, parked.rows), (3, 1));
    assert_eq!(parked.y + parked.rows, f.rows - 1);
    let last_tab = targets
        .iter()
        .filter_map(|(target, rect)| {
            matches!(target, TabTarget::Pane(_)).then_some(rect.y + rect.rows)
        })
        .max()
        .unwrap();
    assert_eq!(new.y, last_tab);
    assert!(new.y + new.rows < parked.y);
    assert!(f.cells[usize::from(new.y * f.cols)].bg != f.cells[0].bg);
    for row in 0..new.rows {
        assert_eq!(
            actions(Router::default().route(
                click(Point {
                    x: new.x,
                    y: new.y + row
                }),
                &f
            )),
            if row == new.rows / 2 {
                vec![Action::NewTab]
            } else {
                vec![]
            }
        );
        assert_eq!(
            actions(Router::default().route(
                click(Point {
                    x: parked.x,
                    y: parked.y
                }),
                &f
            )),
            vec![Action::Parked]
        );
    }
    ws.apply(&Action::Config).unwrap();
    let config = frame(&ws);
    let bounds = dialog_bounds_for(f.cols, f.rows, DialogKind::Config);
    assert_eq!(
        config.cells[usize::from(bounds.y * f.cols + bounds.x)].bg,
        Color::Indexed(24)
    );
    ws.ui.dialog = None;
    ws.help = true;
    let help = frame(&ws);
    let bounds = help_bounds(f.cols, f.rows);
    assert_eq!(
        help.cells[usize::from(bounds.y * f.cols + bounds.x)].bg,
        Color::Indexed(94)
    );
    ws.help = false;
    for (action, kind, icon) in [
        (Action::Config, DialogKind::Config, "⚙︎"),
        (Action::GridPicker, DialogKind::Grid, "▦"),
        (Action::Parked, DialogKind::Parked, "⊟"),
        (Action::Notifications, DialogKind::Notifications, "N"),
    ] {
        ws.apply(&action).unwrap();
        let popup = frame(&ws);
        let bounds = dialog_bounds_for(f.cols, f.rows, kind);
        assert_eq!(
            popup.cells[usize::from(bounds.y * f.cols + bounds.x + 1)].text,
            icon
        );
        let mut display = Terminal::new(popup.cols, popup.rows);
        display.feed(&terminal_diff(None, &popup));
        assert_eq!(display.snapshot().cells, popup.cells);
        ws.apply(&Action::DialogClose).unwrap();
    }
    for action in [Action::ClosePaneRequest(2), Action::ParkRequest(2)] {
        ws.apply(&action).unwrap();
        let kind = ws.ui.dialog.unwrap().kind;
        let bounds = dialog_bounds_for(f.cols, f.rows, kind);
        assert_eq!(close_buttons(bounds)[0].rows, 3);
        let popup = frame(&ws);
        assert_eq!(
            popup.cells[usize::from(bounds.y * f.cols + bounds.x)].bg,
            Color::Indexed(if kind == DialogKind::ParkConfirm {
                kelpmux::native::ui::PARKED_BG
            } else {
                88
            })
        );
    }
}
#[test]
fn help_table_scrolls_to_last_action_and_keeps_columns_aligned() {
    use kelpmux::native::{input::help_bounds, ui::HELP_ROWS};
    for size in [(40, 10), (80, 24), (240, 70)] {
        let mut ws = workspace(size, (1, 1));
        ws.help = true;
        let bounds = help_bounds(ws.cols, ws.rows);
        let f = frame(&ws);
        let text: String = f.cells.iter().map(|c| c.text.as_str()).collect();
        assert!(text.contains("Key"));
        assert!(text.contains("Action"));
        let divider = bounds.x + (bounds.cols / 3).clamp(10, 22) + 1;
        for row in 2..bounds.rows - 1 {
            assert_eq!(
                f.cells[usize::from((bounds.y + row) * f.cols + divider)].text,
                "│"
            );
        }
        ws.apply(&Action::HelpScroll(i16::MAX)).unwrap();
        assert_eq!(ws.ui.help_offset + bounds.rows - 3, HELP_ROWS);
        let f = frame(&ws);
        let text: String = f.cells.iter().map(|c| c.text.as_str()).collect();
        assert!(text.contains("Header drag"));
        let mut terminal = Terminal::new(ws.cols, ws.rows);
        terminal.feed(&terminal_diff(None, &f));
        assert_eq!(terminal.snapshot().cells, f.cells);
    }
}

#[test]
fn config_buttons_use_all_three_rows_and_spacing_does_not_change_settings() {
    use kelpmux::native::{
        ui::DialogKind,
        workspace::{config_targets, dialog_bounds_for},
    };
    for size in [(40, 10), (80, 18), (120, 40), (240, 70)] {
        let mut ws = workspace(size, (1, 1));
        ws.apply(&Action::Config).unwrap();
        let f = frame(&ws);
        let bounds = dialog_bounds_for(ws.cols, ws.rows, DialogKind::Config);
        let targets = config_targets(bounds);
        for (_, _, rect) in &targets {
            assert!(rect.x >= bounds.x && rect.x + rect.cols <= bounds.x + bounds.cols);
            assert!(rect.y > bounds.y && rect.y + rect.rows < bounds.y + bounds.rows);
            if size.1 >= 20 {
                assert_eq!(rect.rows, 3);
            }
        }
        for pair in targets.windows(2) {
            let left = pair[0].2;
            let right = pair[1].2;
            assert_eq!(left.x + left.cols + 1, right.x);
            assert!(
                Router::default()
                    .route(
                        click(Point {
                            x: left.x + left.cols,
                            y: left.y
                        }),
                        &f
                    )
                    .is_empty()
            );
        }
        let target = targets
            .iter()
            .find(|(_, value, _)| *value == Some(true))
            .unwrap()
            .2;
        for y in target.y..target.y + target.rows {
            assert_eq!(
                actions(Router::default().route(click(Point { x: target.x, y }), &f)),
                vec![Action::NotificationSoundToggle]
            );
        }
    }
}
#[test]
fn parking_and_restore_confirm_before_mutation_and_escape_cancels() {
    use kelpmux::native::ui::DialogKind;
    let mut ws = workspace((120, 40), (2, 1));
    ws.apply(&Action::Read(1)).unwrap();
    let original = ws.terminal_sizes();
    let requested =
        actions(Router::default().route(InputEvent::Bytes(b"\x02pX".to_vec()), &frame(&ws)));
    assert_eq!(requested, vec![Action::ParkRequest(1)]);
    ws.apply(&requested[0]).unwrap();
    assert!(!ws.panes[0].parked);
    assert_eq!(ws.terminal_sizes(), original);
    assert_eq!(ws.ui.dialog.unwrap().kind, DialogKind::ParkConfirm);
    let cancel = actions(Router::default().route(InputEvent::Bytes(vec![27]), &frame(&ws)));
    for action in cancel {
        ws.apply(&action).unwrap();
    }
    assert!(!ws.panes[0].parked);
    ws.apply(&Action::ParkRequest(1)).unwrap();
    for action in actions(Router::default().route(InputEvent::Bytes(b"\r".to_vec()), &frame(&ws))) {
        ws.apply(&action).unwrap();
    }
    assert!(ws.panes[0].parked);
    for action in [Action::Focus(1), Action::Read(1), Action::Fullscreen(1)] {
        ws.apply(&action).unwrap();
        assert!(ws.panes[0].parked);
        assert_eq!(ws.ui.dialog.unwrap().kind, DialogKind::RestoreConfirm);
        let popup = frame(&ws);
        let bounds = kelpmux::native::workspace::dialog_bounds_for(
            popup.cols,
            popup.rows,
            DialogKind::RestoreConfirm,
        );
        let button = kelpmux::native::workspace::close_buttons(bounds)[1];
        assert_eq!(
            popup.cells[usize::from(button.y * popup.cols + button.x)].bg,
            Color::Indexed(kelpmux::native::ui::RESTORE_BG)
        );
        ws.apply(&Action::DialogClose).unwrap();
    }
    ws.apply(&Action::Parked).unwrap();
    let choose = actions(Router::default().route(InputEvent::Bytes(b"\r".to_vec()), &frame(&ws)));
    assert_eq!(choose, vec![Action::RestoreRequest(1)]);
    ws.apply(&choose[0]).unwrap();
    assert!(ws.panes[0].parked);
    assert_eq!(ws.ui.dialog.unwrap().kind, DialogKind::RestoreConfirm);
    for action in actions(Router::default().route(InputEvent::Bytes(vec![27]), &frame(&ws))) {
        ws.apply(&action).unwrap();
    }
    assert!(ws.panes[0].parked);
    ws.apply(&Action::RestoreRequest(1)).unwrap();
    for action in actions(Router::default().route(InputEvent::Bytes(b"\r".to_vec()), &frame(&ws))) {
        ws.apply(&action).unwrap();
    }
    assert!(!ws.panes[0].parked);
    assert_eq!(ws.active, 1);
}

#[test]
fn parked_tab_control_fits_all_positions_and_remains_reachable_when_all_parked() {
    use kelpmux::native::{
        ui::TabPosition,
        workspace::{TabTarget, tab_targets},
    };
    for size in [(40, 10), (80, 24), (120, 40), (240, 70)] {
        let position = TabPosition::Left;
        for count in 0..=9 {
            let mut ws = workspace(size, (3, 3));
            ws.ui.config.tab_position = position;
            for id in count + 1..=9 {
                ws.apply(&Action::Park(id)).unwrap();
            }
            if count > 0 {
                ws.apply(&Action::Read(1)).unwrap();
            }
            let f = frame(&ws);
            let targets = tab_targets(f.cols, f.rows, &f.ui.config, count as usize, 0, 0);
            for (i, (_, rect)) in targets.iter().enumerate() {
                assert!(rect.x + rect.cols <= f.cols && rect.y + rect.rows <= f.rows);
                for (_, other) in targets.iter().skip(i + 1) {
                    assert!(
                        rect.x + rect.cols <= other.x
                            || other.x + other.cols <= rect.x
                            || rect.y + rect.rows <= other.y
                            || other.y + other.rows <= rect.y
                    );
                }
            }
            let parked = targets
                .iter()
                .find(|(t, _)| *t == TabTarget::Parked)
                .unwrap()
                .1;
            for (target, rect) in &targets {
                if let TabTarget::Pane(index) = target {
                    if position.resolve(f.cols, f.rows) == TabPosition::Left {
                        continue;
                    }
                    let bg = Color::Indexed(if *index == 0 { 240 } else { 236 });
                    assert_eq!(f.cells[usize::from(rect.y * f.cols + rect.x)].bg, bg);
                    for (control, symbol, color) in [
                        (kelpmux::native::workspace::tab_park(*rect), "⊟", 141),
                        (kelpmux::native::workspace::tab_close(*rect), "×", 203),
                    ] {
                        let cell = &f.cells[usize::from(control.y * f.cols + control.x + 1)];
                        assert_eq!(cell.text, symbol);
                        assert_eq!(cell.fg, Color::Indexed(color));
                        for x in control.x..control.x + control.cols {
                            assert_eq!(f.cells[usize::from(control.y * f.cols + x)].bg, bg);
                        }
                    }
                }
            }
            assert_eq!(
                actions(Router::default().route(
                    click(Point {
                        x: parked.x,
                        y: parked.y
                    }),
                    &f
                )),
                vec![Action::Parked]
            );
        }
    }
}

#[test]
fn parked_table_animates_status_and_modals_dim_without_altering_terminal_contents() {
    use kelpmux::native::{ui::DialogKind, workspace::dialog_bounds_for};
    let mut ws = workspace((120, 40), (2, 1));
    ws.apply(&Action::Read(1)).unwrap();
    let body = ws.layout()[0].body;
    let mut terminal = Terminal::new(body.cols, body.rows);
    terminal.feed(b"\x1b[38;2;120;200;240m\x1b[48;2;100;80;60mcontent");
    let screen = terminal.snapshot();
    let screens = BTreeMap::from([(1, screen.clone())]);
    let original = compose(&ws, &screens, true, None, 0);
    let at = usize::from(body.y * ws.cols + body.x);
    for action in [
        Action::Config,
        Action::Help,
        Action::ClosePaneRequest(1),
        Action::ParkRequest(1),
    ] {
        ws.help = false;
        ws.ui.dialog = None;
        ws.apply(&action).unwrap();
        let modal = compose(&ws, &screens, true, None, 0);
        assert_eq!(modal.cells[at].text, original.cells[at].text);
        assert_eq!(modal.cells[at].fg, Color::Rgb(50, 84, 100));
        assert_eq!(modal.cells[at].bg, Color::Rgb(42, 33, 25));
        assert_eq!(screens[&1], screen);
        let mut display = Terminal::new(ws.cols, ws.rows);
        display.feed(&terminal_diff(None, &modal));
        assert_eq!(display.snapshot().cells, modal.cells);
    }
    ws.ui.dialog = None;
    ws.panes[1].status = Status::Working;
    ws.panes[1].title = "A parked agent".into();
    ws.apply(&Action::Park(2)).unwrap();
    ws.apply(&Action::Parked).unwrap();
    let bounds = dialog_bounds_for(ws.cols, ws.rows, DialogKind::Parked);
    let a = compose(&ws, &screens, true, None, 0);
    let b = compose(&ws, &screens, true, None, 4);
    assert_ne!(a.cells, b.cells);
    for (before, after) in a.cells.iter().zip(&b.cells) {
        assert_eq!(before.bg, after.bg);
        if !kelpmux::native::ui::SPINNER_FRAMES.contains(&before.text.as_str()) {
            assert_eq!(before.text, after.text);
            assert_eq!(before.fg, after.fg);
        }
    }
    let accent = usize::from((bounds.y + 3) * ws.cols + bounds.x);
    assert_eq!(a.cells[accent].text, "▌");
    assert_eq!(a.cells[accent].fg, Color::Rgb(109, 174, 240));
}

#[test]
fn six_grids_fit_device_profiles_and_preserve_other_terminals() {
    for size in [(40, 10), (80, 30), (160, 50), (240, 70)] {
        for shape in GRIDS {
            let mut ws = workspace(size, shape);
            let original = ws.layout();
            let sizes = ws.terminal_sizes();
            for view in &original {
                assert!(view.body.cols > 0 && view.body.rows > 0);
                assert!(view.rect.x + view.rect.cols <= size.0);
                assert!(view.rect.y + view.rect.rows < size.1);
            }
            ws.apply(&Action::Read(1)).unwrap();
            ws.apply(&Action::ReadResize { cols: 85, rows: 21 })
                .unwrap();
            assert_eq!(ws.grid_layout(), original);
            for item in sizes.iter().skip(1) {
                assert!(ws.terminal_sizes().contains(item));
            }
            let cap = ws.layout()[0].rect;
            ws.apply(&Action::Fullscreen(1)).unwrap();
            assert!(ws.layout()[0].rect.cols >= cap.cols);
            ws.apply(&Action::Fullscreen(1)).unwrap();
            assert_eq!(ws.layout()[0].rect, cap);
        }
    }
}
#[test]
fn custom_prefix_preserves_alt_editing_and_observers() {
    let mut ws = workspace((160, 50), (2, 2));
    ws.ui.config.prefix = 1;
    ws.ui.config.bindings.insert("x".into(), "grid".into());
    let f = frame(&ws);
    let mut router = Router::default();
    assert!(
        matches!(&router.route(InputEvent::Bytes(b"\x1bf\x1bb\x1b[1;3D".to_vec()),&f)[..],[UiMessage::Input(bytes)] if bytes==b"\x1bf\x1bb\x1b[1;3D")
    );
    assert_eq!(
        actions(router.route(InputEvent::Bytes(b"\x01x".to_vec()), &f)),
        vec![Action::CloseReading]
    );
    ws.apply(&Action::FocusDirection { dx: 1, dy: 0 }).unwrap();
    assert_eq!(ws.active, 2);
    ws.apply(&Action::FocusDirection { dx: 0, dy: 1 }).unwrap();
    assert_eq!(ws.active, 4);
    ws.apply(&Action::FocusDirection { dx: 1, dy: 0 }).unwrap();
    assert_eq!(ws.active, 4);
    let mut observer = f;
    observer.controller = false;
    assert!(
        Router::default()
            .route(InputEvent::Bytes(b"\x01x".to_vec()), &observer)
            .is_empty()
    );
}
#[test]
fn agent_filters_and_move_keep_identity() {
    let mut ws = workspace((160, 50), (2, 2));
    for pane in &mut ws.panes {
        pane.kind = Some(Kind::Codex);
    }
    ws.panes[0].status = Status::Working;
    ws.panes[1].status = Status::InputNeeded;
    ws.panes[2].status = Status::TurnFinished;
    ws.panes[3].status = Status::Failed;
    ws.apply(&Action::Agents(AgentFilter::Attention)).unwrap();
    assert_eq!(ws.dialog_entries(), vec![2, 4]);
    ws.apply(&Action::Agents(AgentFilter::Finished)).unwrap();
    assert_eq!(ws.dialog_entries(), vec![3]);
    assert_eq!(
        actions(Router::default().route(InputEvent::Bytes(b"\r".to_vec()), &frame(&ws))),
        vec![Action::Focus(3), Action::DialogClose]
    );
    ws.apply(&Action::MovePicker).unwrap();
    let emitted = actions(Router::default().route(InputEvent::Bytes(b"4".to_vec()), &frame(&ws)));
    assert_eq!(
        emitted,
        vec![
            Action::Swap {
                source: 1,
                target: 4
            },
            Action::DialogClose
        ]
    );
    for action in emitted {
        ws.apply(&action).unwrap();
    }
    assert_eq!(ws.panes[3].id, 1);
    assert_eq!(ws.panes[3].palette, 1);
}
#[test]
fn full_card_highlight_and_unicode_roundtrip() {
    let mut ws = workspace((160, 50), (2, 2));
    ws.ui.unused = vec![1, 2, 3, 4];
    ws.apply(&Action::GridPicker).unwrap();
    ws.apply(&Action::DialogPick(3)).unwrap();
    let f = frame(&ws);
    let card = grid_cards(dialog_bounds(f.cols, f.rows))[3];
    for y in card.y..card.y + card.rows {
        for x in card.x..card.x + card.cols {
            assert_eq!(
                f.cells[usize::from(y) * usize::from(f.cols) + usize::from(x)].bg,
                Color::Indexed(24)
            );
        }
    }
    let mut terminal = Terminal::new(f.cols, f.rows);
    terminal.feed(&terminal_diff(None, &f));
    assert_eq!(terminal.snapshot().cells, f.cells);
}
#[test]
fn tab_body_mouse_and_dialog_close_have_separate_hit_targets() {
    let mut ws = workspace((160, 50), (2, 2));
    ws.apply(&Action::Read(1)).unwrap();
    let mut f = frame(&ws);
    f.panes[0].modes.mouse_click = true;
    let rect = f.panes[0].rect;
    let mut router = Router::default();
    assert!(matches!(
        router
            .route(
                click(Point {
                    x: rect.x,
                    y: rect.y
                }),
                &f
            )
            .last(),
        Some(UiMessage::Mouse(_))
    ));
    let event = InputEvent::Mouse(MouseEvent {
        position: Point {
            x: rect.x + rect.cols + 4,
            y: rect.y + rect.rows + 1,
        },
        kind: MouseKind::Move,
        button: 0,
        shift: false,
        alt: false,
        ctrl: false,
    });
    assert!(router.route(event, &f).is_empty());
    ws.apply(&Action::GridPicker).unwrap();
    let f = frame(&ws);
    let bounds = dialog_bounds(f.cols, f.rows);
    assert_eq!(
        actions(Router::default().route(
            click(Point {
                x: bounds.x + bounds.cols - 1,
                y: bounds.y
            }),
            &f
        )),
        vec![Action::DialogClose]
    );
    assert_eq!(
        actions(Router::default().route(click(Point { x: 0, y: 0 }), &f)),
        vec![Action::DialogClose]
    );
}
#[test]
fn selected_number_and_title_have_distinct_colors_and_agent_shortcuts_use_pane_numbers() {
    let mut ws = workspace((160, 50), (2, 2));
    let f = frame(&ws);
    assert_eq!(f.cells[3].fg, Color::Rgb(220, 221, 221));
    for pane in &mut ws.panes {
        pane.kind = Some(Kind::Claude);
    }
    ws.panes[3].status = Status::InputNeeded;
    ws.apply(&Action::Agents(AgentFilter::Attention)).unwrap();
    assert_eq!(
        actions(Router::default().route(InputEvent::Bytes(b"4".to_vec()), &frame(&ws))),
        vec![Action::Focus(4), Action::DialogClose]
    );
}
#[test]
fn agent_picker_scrolls_to_selection_on_small_tablet() {
    let mut ws = workspace((40, 10), (3, 3));
    for pane in &mut ws.panes {
        pane.kind = Some(Kind::Codex);
    }
    ws.apply(&Action::Agents(AgentFilter::All)).unwrap();
    ws.apply(&Action::DialogPick(8)).unwrap();
    let f = frame(&ws);
    let bounds = dialog_bounds(f.cols, f.rows);
    let row = kelpmux::native::workspace::parked_cards(bounds, 8, 9)
        .last()
        .unwrap()
        .1
        .y
        + 1;
    let text = f.cells
        [usize::from(row) * usize::from(f.cols)..usize::from(row + 1) * usize::from(f.cols)]
        .iter()
        .map(|c| c.text.as_str())
        .collect::<String>();
    assert!(text.contains('9'));
    assert_eq!(
        actions(
            Router::default().route(
                click(Point {
                    x: kelpmux::native::workspace::session_control(
                        *kelpmux::native::workspace::parked_cards(bounds, 8, 9)
                            .last()
                            .map(|(_, rect)| rect)
                            .unwrap()
                    )
                    .x,
                    y: row
                }),
                &f
            )
        ),
        vec![Action::Focus(9), Action::DialogClose]
    );
}
#[test]
fn responsive_tabs_keep_all_panes_without_overlays_and_mouse_selects_tabs() {
    use kelpmux::native::{
        ui::TabPosition,
        workspace::{TabTarget, tab_targets},
    };
    for size in [(40, 10), (80, 30), (160, 50), (240, 70)] {
        let position = TabPosition::Left;
        let mut ws = workspace(size, (3, 3));
        ws.ui.config.tab_position = position;
        ws.apply(&Action::Select(9)).unwrap();
        let views = ws.layout();
        assert_eq!(views.len(), 9);
        assert!(views.iter().all(|v| !v.overlay));
        assert_eq!(views.iter().filter(|v| v.body.cols > 0).count(), 1);
        let body = views[8].body;
        assert!(body.cols >= 12 && body.rows > 0);
        assert!(body.x + body.cols <= size.0 && body.y + body.rows <= size.1);
        assert_eq!(
            body.y + body.rows == size.1,
            position.resolve(size.0, size.1) == TabPosition::Left
        );
        assert_eq!(ws.terminal_sizes().len(), 9);
        let f = frame(&ws);
        let targets = tab_targets(f.cols, f.rows, &f.ui.config, 9, 8, 0);
        let (_, rect) = targets
            .iter()
            .find(|(target, _)| *target == TabTarget::Pane(8))
            .unwrap();
        let mut router = Router::default();
        assert_eq!(
            actions(router.route(
                click(Point {
                    x: rect.x,
                    y: rect.y
                }),
                &f
            )),
            vec![Action::Focus(9)]
        );
        let messages = router.route(
            click(Point {
                x: kelpmux::native::workspace::tab_close(*rect).x,
                y: kelpmux::native::workspace::tab_close(*rect).y,
            }),
            &f,
        );
        assert_eq!(actions(messages), vec![Action::ClosePaneRequest(9)]);
        let mut term = Terminal::new(f.cols, f.rows);
        term.feed(&terminal_diff(None, &f));
        assert_eq!(term.snapshot().cells, f.cells);
    }
    assert_eq!(TabPosition::Left.resolve(40, 10), TabPosition::Left);
    assert_eq!(TabPosition::Left.resolve(120, 40), TabPosition::Left);
    assert_eq!(TabPosition::Left.resolve(240, 70), TabPosition::Left);
}
#[test]
fn config_sound_choices_and_close_confirmation_require_explicit_consent() {
    use kelpmux::native::workspace::{config_targets, dialog_bounds_for};
    let mut ws = workspace((120, 40), (2, 2));
    ws.apply(&Action::Config).unwrap();
    let f = frame(&ws);
    let bounds = dialog_bounds_for(f.cols, f.rows, f.ui.dialog.unwrap().kind);
    let choice = config_targets(bounds)
        .into_iter()
        .find(|(_, value, _)| *value == Some(true))
        .unwrap()
        .2;
    assert_eq!(
        actions(Router::default().route(
            click(Point {
                x: choice.x,
                y: choice.y
            }),
            &f
        )),
        vec![Action::NotificationSoundToggle]
    );
    ws.apply(&Action::ClosePaneRequest(2)).unwrap();
    assert_eq!(ws.ui.dialog.unwrap().selection, 1);
    let f = frame(&ws);
    assert_eq!(
        actions(Router::default().route(InputEvent::Bytes(b"\r".to_vec()), &f)),
        vec![Action::ClosePaneConfirm(2), Action::DialogClose]
    );
    assert_eq!(
        actions(Router::default().route(InputEvent::Bytes(vec![27]), &f)),
        vec![Action::DialogClose]
    );
    ws.apply(&Action::DialogNavigate { dx: 0, dy: 1 }).unwrap();
    let f = frame(&ws);
    assert_eq!(
        actions(Router::default().route(InputEvent::Bytes(b"\r".to_vec()), &f)),
        vec![Action::ClosePaneConfirm(2), Action::DialogClose]
    );
}
#[test]
fn selecting_same_tab_keeps_tabs_and_legacy_width_actions_do_not_limit_content() {
    let mut ws = workspace((240, 70), (3, 3));
    ws.apply(&Action::Select(5)).unwrap();
    ws.apply(&Action::Select(5)).unwrap();
    assert_eq!(ws.reading, ReadingMode::Tabs(5));
    ws.apply(&Action::ReadResize { cols: 90, rows: 3 }).unwrap();
    let cap = ws.layout()[4].body;
    assert_eq!(
        cap.cols,
        240 - kelpmux::native::workspace::sidebar_width(240)
    );
    assert_eq!(cap.rows, 70);
    assert_eq!(cap.y, 0);
    assert_eq!(cap.x, kelpmux::native::workspace::sidebar_width(240));
    ws.apply(&Action::Fullscreen(5)).unwrap();
    assert_eq!(ws.layout()[4].body.cols, ws.cols);
    ws.apply(&Action::Fullscreen(5)).unwrap();
    assert_eq!(ws.layout()[4].body, cap);
    ws.apply(&Action::Read(5)).unwrap();
    assert_eq!(ws.reading, ReadingMode::Grid);
}
#[test]
fn footer_buttons_and_compact_vitals_have_disjoint_hit_targets() {
    let mut ws = workspace((40, 10), (3, 3));
    ws.ui.vitals = vec![
        ("C0".into(), 114),
        ("M52".into(), 141),
        ("14:49".into(), 250),
    ];
    let f = frame(&ws);
    let footer = f.cells[usize::from(f.rows - 1) * usize::from(f.cols)..]
        .iter()
        .map(|c| c.text.as_str())
        .collect::<String>();
    assert!(!footer.contains("14:49"));
    assert!(footer.contains("Parked"));
    assert!(footer.starts_with(" ▦ Tabs  ⚙︎ Config "));
    assert!(footer.find("Parked").unwrap() < footer.find('?').unwrap());
    assert!(!footer.contains('⛶') && !footer.contains('▣'));
    let start = usize::from((f.rows - 1) * f.cols);
    let config = f.controls()[0];
    let trailing = &f.cells[start + usize::from(config.x + config.cols - 1)];
    assert_eq!(trailing.text, " ");
    assert_eq!(trailing.bg, Color::Indexed(24));
    assert!(
        f.cells[start + usize::from(f.footer_cols())..]
            .iter()
            .all(|c| c.bg == Color::Indexed(kelpmux::native::ui::FOOTER_BG))
    );
    assert_eq!(
        actions(Router::default().route(InputEvent::Bytes(b"\x02f".to_vec()), &f)),
        vec![Action::Fullscreen(1)]
    );
    assert_eq!(
        actions(Router::default().route(
            click(Point {
                x: config.x + 1,
                y: f.rows - 1
            }),
            &f
        )),
        vec![Action::Config]
    );
    assert_eq!(
        actions(Router::default().route(
            click(Point {
                x: f.controls()[1].x,
                y: f.rows - 1
            }),
            &f
        )),
        vec![Action::Read(1)]
    );
    assert_eq!(
        actions(Router::default().route(
            click(Point {
                x: 20,
                y: f.rows - 1
            }),
            &f
        )),
        vec![Action::Parked]
    );
    assert_eq!(
        actions(Router::default().route(
            click(Point {
                x: f.controls()[3].x,
                y: f.rows - 1
            }),
            &f
        )),
        vec![Action::Help]
    );
}

#[test]
fn shaded_grid_headers_meet_previous_rows_without_empty_separators() {
    for shape in GRIDS {
        let ws = workspace((160, 50), shape);
        let f = frame(&ws);
        let views = ws.grid_layout();
        for view in &views {
            if view.rect.x > 0 {
                let x = view.rect.x - 1;
                assert_eq!(f.cells[usize::from(view.body.y * f.cols + x)].text, "▎");
                assert_eq!(f.cells[usize::from(view.body.y * f.cols + x - 1)].text, "▕");
                let left = views
                    .iter()
                    .find(|left| {
                        left.rect.y == view.rect.y && left.rect.x + left.rect.cols == x - 1
                    })
                    .unwrap();
                assert_eq!(
                    f.cells[usize::from(view.rect.y * f.cols + left.rect.x + left.rect.cols - 1)]
                        .text,
                    " "
                );
                assert_eq!(
                    f.cells[usize::from(view.body.y * f.cols + x)].fg,
                    Color::Rgb(71, 113, 153)
                );
                assert_eq!(
                    f.cells[usize::from(view.rect.y * f.cols + x)].bg,
                    f.cells[usize::from(view.rect.y * f.cols + view.rect.x)].bg
                );
                assert_eq!(
                    f.cells[usize::from(view.rect.y * f.cols + x - 1)].bg,
                    f.cells[usize::from(view.rect.y * f.cols + left.rect.x)].bg
                );
                assert!(
                    views
                        .iter()
                        .all(|other| !other.body.contains(Point { x, y: view.body.y }))
                );
            }
            if view.rect.y > 0 {
                assert!(
                    views
                        .iter()
                        .any(|upper| upper.rect.y + upper.rect.rows == view.rect.y)
                );
                assert_eq!(view.body.y, view.rect.y + 1);
            }
            let line = &f.cells[usize::from(view.rect.y * f.cols + view.rect.x)];
            assert_eq!(line.text, " ");
            assert!(line.underline);
            assert_eq!(line.underline_color, Some(Color::Rgb(71, 113, 153)));
            assert_eq!(
                line.bg,
                if view.pane.id == ws.active {
                    Color::Rgb(50, 79, 109)
                } else {
                    Color::Rgb(86, 88, 91)
                }
            );
        }
        let mut display = Terminal::new(f.cols, f.rows);
        display.feed(&terminal_diff(None, &f));
        assert_eq!(display.snapshot().cells, f.cells);
    }
}

#[test]
fn responsive_new_tabs_and_graphic_confirmation_have_disjoint_targets() {
    use kelpmux::native::{
        ui::TabPosition,
        workspace::{TabTarget, close_buttons, dialog_bounds_for, tab_targets},
    };
    for size in [(40, 10), (100, 30), (240, 70)] {
        let position = TabPosition::Left;
        let mut ws = workspace(size, (2, 1));
        ws.ui.config.tab_position = position;
        ws.apply(&Action::Select(1)).unwrap();
        let f = frame(&ws);
        let targets = tab_targets(f.cols, f.rows, &f.ui.config, 2, 0, 0);
        for (index, (_, rect)) in targets.iter().enumerate() {
            assert!(rect.x + rect.cols <= f.cols && rect.y + rect.rows <= f.rows);
            for (_, other) in targets.iter().skip(index + 1) {
                assert!(!rect.contains(Point {
                    x: other.x,
                    y: other.y
                }));
                assert!(!other.contains(Point {
                    x: rect.x,
                    y: rect.y
                }));
            }
        }
        let new = targets
            .iter()
            .find(|(target, _)| *target == TabTarget::New)
            .unwrap()
            .1;
        assert_eq!(
            actions(Router::default().route(
                click(Point {
                    x: new.x,
                    y: new.y + new.rows / 2
                }),
                &f
            )),
            vec![Action::NewTab]
        );
        if position == TabPosition::Left && size.1 >= 30 {
            assert_eq!(
                targets
                    .iter()
                    .find(|(t, _)| *t == TabTarget::Pane(0))
                    .unwrap()
                    .1
                    .rows,
                3
            );
        }
        let full = ws.layout()[0].body;
        assert_eq!(full.x + full.cols, ws.cols);
        let full_frame = frame(&ws);
        let edge_actions = actions(Router::default().route(
            click(Point {
                x: ws.cols - 1,
                y: full.y,
            }),
            &full_frame,
        ));
        assert!(!edge_actions.contains(&Action::WrapToggle));
        assert_eq!(
            full_frame.cells[usize::from(full.y * ws.cols + ws.cols - 1)].text,
            " "
        );

        ws.apply(&Action::Config).unwrap();
        let f = frame(&ws);
        let bounds = dialog_bounds_for(f.cols, f.rows, f.ui.dialog.unwrap().kind);
        let choice = kelpmux::native::workspace::config_targets(bounds)
            .into_iter()
            .find(|(index, value, _)| *index == 0 && *value == Some(false))
            .unwrap()
            .2;
        assert_eq!(
            actions(Router::default().route(
                click(Point {
                    x: choice.x,
                    y: choice.y
                }),
                &f
            )),
            Vec::<Action>::new()
        );
        ws.apply(&Action::ClosePaneRequest(2)).unwrap();
        let f = frame(&ws);
        let bounds = dialog_bounds_for(f.cols, f.rows, f.ui.dialog.unwrap().kind);
        assert!(bounds.cols <= 52 && bounds.rows <= 9);
        let buttons = close_buttons(bounds);
        for (index, button) in buttons.into_iter().enumerate() {
            let point = Point {
                x: button.x,
                y: button.y + button.rows - 1,
            };
            let actual = actions(Router::default().route(click(point), &f));
            let expected = if index == 0 {
                vec![Action::DialogClose]
            } else {
                vec![Action::ClosePaneConfirm(2), Action::DialogClose]
            };
            assert_eq!(actual, expected);
            assert_eq!(
                f.cells[usize::from(point.y * f.cols + point.x)].bg,
                Color::Indexed(if index == 0 { 24 } else { 196 })
            );
        }
    }
}

#[test]
fn long_tab_titles_scroll_once_then_stop_without_moving_terminal_content() {
    use kelpmux::native::ui::TabPosition;
    let mut ws = workspace((100, 30), (2, 1));
    ws.ui.config.tab_position = TabPosition::Left;
    ws.panes[0].title = "long title 界 with its useful ending".into();
    ws.apply(&Action::Select(1)).unwrap();
    let initial = frame(&ws);
    ws.ui.title_ticks.insert(1, 48);
    let middle = frame(&ws);
    assert_ne!(initial.cells, middle.cells);
    assert_eq!(initial.panes, middle.panes);
    ws.ui.title_ticks.insert(1, 1000);
    let final_frame = frame(&ws);
    assert_eq!(initial.cells, final_frame.cells);
    let mut display = Terminal::new(100, 30);
    display.feed(&terminal_diff(None, &middle));
    assert_eq!(display.snapshot().cells, middle.cells);
}

#[test]
fn neutral_tabs_ignore_legacy_palette_settings_and_numbers_focus() {
    use kelpmux::native::{
        ui::TabPosition,
        workspace::{TabTarget, color_cards, dialog_bounds, tab_number, tab_targets},
    };
    for size in [(40, 10), (120, 40), (240, 70)] {
        let mut ws = workspace(size, (2, 1));
        ws.ui.config.tab_position = TabPosition::Left;
        ws.apply(&Action::Select(1)).unwrap();
        let f = frame(&ws);
        let targets = tab_targets(f.cols, f.rows, &f.ui.config, 2, 0, 0);
        for index in 0..2 {
            let Some((_, rect)) = targets
                .iter()
                .find(|(target, _)| *target == TabTarget::Pane(index))
            else {
                continue;
            };
            let rect = *rect;
            let number = tab_number(rect);
            let number_cell = &f.cells[usize::from(number.y * f.cols + number.x + 1)];
            assert_eq!(
                number_cell.fg,
                if index == 0 {
                    Color::Rgb(220, 221, 221)
                } else {
                    Color::Rgb(95, 175, 255)
                }
            );
            for x in number.x + 3..number.x + 5 {
                assert_eq!(f.cells[usize::from(number.y * f.cols + x)].text, " ");
                assert_eq!(
                    f.cells[usize::from(number.y * f.cols + x)].bg,
                    if index == 0 {
                        Color::Rgb(50, 79, 109)
                    } else {
                        Color::Rgb(38, 41, 45)
                    }
                );
            }
            assert_eq!(
                f.cells[usize::from(rect.y * f.cols + rect.x)].fg,
                if index == 0 {
                    Color::Rgb(95, 175, 255)
                } else {
                    Color::Indexed(244)
                }
            );
            if rect.rows >= 3 {
                let title = &f.cells[usize::from((rect.y + 1) * f.cols + rect.x + 2)];
                assert_eq!(title.text, "a");
                assert_eq!(title.fg, Color::Rgb(220, 221, 221));
                assert_eq!(
                    title.bg,
                    if index == 0 {
                        Color::Rgb(50, 79, 109)
                    } else {
                        Color::Rgb(38, 41, 45)
                    }
                );
            }
            let point = Point {
                x: number.x + 1,
                y: number.y,
            };
            assert_eq!(
                actions(Router::default().route(click(point), &f)),
                vec![Action::Focus(index as u64 + 1)]
            );
        }
        let ids: Vec<_> = ws.panes.iter().map(|pane| pane.id).collect();
        ws.apply(&Action::TabColor(2)).unwrap();
        for color in 0..9 {
            let dialog = frame(&ws);
            let card = color_cards(dialog_bounds(dialog.cols, dialog.rows))[color];
            let messages = actions(Router::default().route(
                click(Point {
                    x: card.x + 1,
                    y: card.y,
                }),
                &dialog,
            ));
            assert_eq!(
                messages,
                vec![
                    Action::TabColorSet {
                        pane: 2,
                        color: color as u8
                    },
                    Action::DialogClose
                ]
            );
            for action in messages {
                ws.apply(&action).unwrap();
            }
            assert_eq!(ws.active, 1);
            assert_eq!(ws.panes[1].palette, color as u8);
            assert_eq!(ws.ui.config.pane_colors.get(&2), Some(&(color as u8)));
            assert_eq!(ws.panes.iter().map(|pane| pane.id).collect::<Vec<_>>(), ids);
            let rendered = frame(&ws);
            assert_eq!(
                rendered.cells, f.cells,
                "legacy palette settings must not recolor neutral tabs"
            );
            let mut display = Terminal::new(rendered.cols, rendered.rows);
            display.feed(&terminal_diff(None, &rendered));
            assert_eq!(display.snapshot().cells, rendered.cells);
            ws.apply(&Action::TabColor(2)).unwrap();
        }
        assert!(
            ws.apply(&Action::TabColorSet { pane: 2, color: 9 })
                .is_err()
        );
    }
}

#[test]
fn terminal_content_has_no_blank_side_margins_in_tabs_or_grid() {
    use kelpmux::native::ui::TabPosition;
    let position = TabPosition::Left;
    let mut ws = workspace((120, 40), (2, 1));
    ws.ui.config.tab_position = position;
    ws.apply(&Action::Fullscreen(1)).unwrap();
    let mut f = frame(&ws);
    let body = f.panes[0].body;
    assert_eq!(body.x + body.cols, f.cols);
    assert_eq!(body.x, 0);
    f.panes[0].modes.mouse_click = true;
    for x in [body.x, body.x + body.cols - 1] {
        let point = Point { x, y: body.y + 2 };
        assert!(
            Router::default()
                .route(click(point), &f)
                .iter()
                .any(|message| matches!(message, UiMessage::Mouse { .. }))
        );
    }
    ws.apply(&Action::CloseReading).unwrap();
    for view in ws.layout() {
        assert_eq!(view.body.x, view.rect.x);
        assert_eq!(view.body.x + view.body.cols, view.rect.x + view.rect.cols);
    }
}

#[test]
fn tab_bodies_fill_available_width_despite_legacy_width_settings() {
    use kelpmux::native::{ui::TabPosition, workspace::tab_body};
    let position = TabPosition::Left;
    let mut ws = workspace((120, 40), (1, 1));
    ws.ui.config.tab_position = position;
    let available = if position == TabPosition::Left {
        ws.cols - kelpmux::native::workspace::sidebar_width(ws.cols)
    } else {
        120
    };
    for cap in [
        available - 21,
        available - 20,
        available - 19,
        available,
        available + 1,
    ] {
        ws.ui.config = serde_json::from_value(serde_json::json!({
            "tab_position": position,
            "read_width": cap,
            "wrap_lines": true,
            "remembered_read_widths": [80, 85, 90]
        }))
        .unwrap();
        let capped = tab_body(ws.cols, ws.rows, &ws.ui.config, false, None);
        let full = tab_body(ws.cols, ws.rows, &ws.ui.config, true, None);
        assert_eq!(full.cols, ws.cols);
        assert_eq!(capped.cols, available);
        let saved = serde_json::to_value(&ws.ui.config).unwrap();
        for key in ["read_width", "wrap_lines", "remembered_read_widths"] {
            assert!(saved.get(key).is_none());
        }
    }
}

#[test]
fn working_tabs_keep_motion_inside_cards_and_notifications_out_of_titles() {
    use kelpmux::native::{
        ui::TabPosition,
        workspace::{TabTarget, tab_close, tab_number, tab_park, tab_targets},
    };
    for (position, size) in [
        (TabPosition::Left, (120, 40)),
        (TabPosition::Left, (240, 70)),
        (TabPosition::Left, (40, 10)),
    ] {
        for active in [1, 2] {
            let mut ws = workspace(size, (2, 1));
            ws.ui.config.tab_position = position;
            ws.panes[0].status = Status::Working;
            ws.panes[0].title = "Wide 界 title".into();
            ws.panes[1].status = Status::Unknown;
            ws.apply(&Action::Select(active)).unwrap();
            // Keep the working tab visible on a one-tab horizontal viewport.
            if size.0 == 40 && active == 2 {
                continue;
            }
            ws.ui.notifications.push(Notification {
                bell: false,
                id: 1,
                pane: 1,
                title: "Question".into(),
                status: Status::InputNeeded,
                at: 1,
                read: false,
                workspace: "test".into(),
                origin: Some(NotificationOrigin {
                    run: "test-run".into(),
                    pid: 0,
                }),
            });
            let tab = tab_targets(ws.cols, ws.rows, &ws.ui.config, 2, active - 1, 0)
                .into_iter()
                .find(|(target, _)| *target == TabTarget::Pane(0))
                .unwrap()
                .1;
            let body = ws
                .layout()
                .into_iter()
                .find(|view| view.pane.id == active as u64)
                .unwrap()
                .body;
            let mut terminal = Terminal::new(body.cols, body.rows);
            terminal.feed(b"\x1b[48;2;31;31;31mcontent\x1b[0m");
            let screens = BTreeMap::from([(active as u64, terminal.snapshot())]);
            let a = compose(&ws, &screens, true, None, 0);
            let b = compose(&ws, &screens, true, None, 3);
            assert_ne!(a.cells, b.cells);
            for (index, (before, after)) in a.cells.iter().zip(&b.cells).enumerate() {
                if before != after {
                    assert!(tab.contains(Point {
                        x: (index % usize::from(ws.cols)) as u16,
                        y: (index / usize::from(ws.cols)) as u16
                    }));
                }
            }
            for control in [tab_number(tab), tab_close(tab), tab_park(tab)] {
                for x in control.x..control.x + control.cols {
                    let index = usize::from(control.y * ws.cols + x);
                    assert_eq!(
                        (&a.cells[index].text, a.cells[index].fg),
                        (&b.cells[index].text, b.cells[index].fg)
                    );
                }
            }
            let bell = usize::from((tab.y + 1) * ws.cols + tab.x + 2);
            assert_eq!(
                b.cells[bell].text,
                ws.panes[0].title.chars().next().unwrap().to_string()
            );
            assert_eq!(b.cells[bell].width, 1);
            let mut display = Terminal::new(ws.cols, ws.rows);
            display.feed(&terminal_diff(None, &a));
            assert_eq!(display.snapshot().cells, a.cells);
            display.feed(&terminal_diff(Some(&a), &b));
            assert_eq!(display.snapshot().cells, b.cells);
            ws.apply(&Action::Acknowledge(1)).unwrap();
            ws.panes[0].status = Status::Unknown;
            let stopped = compose(&ws, &screens, true, None, 16);
            assert_eq!(stopped.cells, compose(&ws, &screens, true, None, 32).cells);
            assert!(
                !stopped
                    .cells
                    .iter()
                    .any(|cell| cell.text == kelpmux::native::ui::ALERT_ICON)
            );
        }
    }
}

#[test]
fn tab_folder_subtitles_and_horizontal_bars_touch_terminal_content() {
    use kelpmux::native::{
        ui::TabPosition,
        workspace::{TabTarget, tab_targets},
    };
    let position = TabPosition::Left;
    let mut ws = workspace((120, 40), (2, 1));
    ws.ui.config.tab_position = position;
    ws.panes[0].title = "Conversation name".into();
    ws.panes[0].cwd = "/home/joan/repos/project".into();
    ws.apply(&Action::Select(1)).unwrap();
    let f = frame(&ws);
    let tab = tab_targets(f.cols, f.rows, &f.ui.config, 2, 0, 0)
        .into_iter()
        .find(|(target, _)| *target == TabTarget::Pane(0))
        .unwrap()
        .1;
    let folder = usize::from(if position == TabPosition::Left {
        (tab.y + 2) * f.cols + tab.x + 2
    } else {
        tab.y * f.cols + tab.x + 7
    });
    let name = usize::from((tab.y + 1) * f.cols + tab.x + 2);
    assert_eq!(
        f.cells[folder..folder + 7]
            .iter()
            .map(|cell| cell.text.as_str())
            .collect::<String>(),
        "project"
    );
    assert_ne!(f.cells[folder].fg, f.cells[name].fg);
    for kind in [Some(Kind::Claude), Some(Kind::Codex), None] {
        ws.panes[0].kind = kind;
        let f = frame(&ws);
        let subtitle = f.cells[folder..folder + usize::from(tab.cols - 4)]
            .iter()
            .map(|cell| cell.text.as_str())
            .collect::<String>();
        assert_eq!(
            subtitle.trim_end(),
            kind.map_or_else(
                || "project".into(),
                |kind| format!("project · {}", kind.as_str())
            )
        );
    }
    ws.panes[0].kind = Some(Kind::Codex);
    ws.panes[0].cwd = "/repos/a-very-long-project-folder".into();
    let f = frame(&ws);
    let subtitle = f.cells[folder..folder + usize::from(tab.cols - 4)]
        .iter()
        .map(|cell| cell.text.as_str())
        .collect::<String>();
    assert!(subtitle.trim_end().ends_with("… · codex"), "{subtitle}");
    if position != TabPosition::Left {
        let body = f.panes[0].body;
        assert_eq!(body.rows, f.rows - 3);
        if position == TabPosition::Left {
            assert_eq!(body.y, tab.y + tab.rows);
        } else {
            assert_eq!(body.y + body.rows, tab.y);
        }
    }
}

#[test]
fn parked_entries_scroll_and_only_buttons_restore_or_close() {
    use kelpmux::native::{
        ui::DialogKind,
        workspace::{dialog_bounds_for, parked_cards, parked_controls},
    };
    for size in [(40, 10), (120, 40)] {
        let mut ws = workspace(size, (3, 3));
        for id in 1..=9 {
            ws.apply(&Action::Park(id)).unwrap();
        }
        ws.apply(&Action::Parked).unwrap();
        for selection in [0, 4, 8] {
            ws.apply(&Action::DialogPick(selection)).unwrap();
            let f = frame(&ws);
            let bounds = dialog_bounds_for(f.cols, f.rows, DialogKind::Parked);
            let cards = parked_cards(bounds, selection, 9);
            assert!(cards.iter().any(|(index, _)| *index == selection));
            for (index, rect) in cards {
                assert_eq!(rect.rows, 4);
                assert!(rect.y + rect.rows <= bounds.y + bounds.rows);
                for row in 0..rect.rows {
                    assert_eq!(
                        f.cells[usize::from((rect.y + row) * f.cols + rect.x)].text,
                        "▌"
                    );
                    assert_eq!(
                        actions(Router::default().route(
                            click(Point {
                                x: rect.x + 1,
                                y: rect.y + row
                            }),
                            &f
                        )),
                        vec![Action::DialogPick(index)]
                    );
                    let [restore, close] = parked_controls(rect);
                    assert_eq!(
                        actions(Router::default().route(
                            click(Point {
                                x: restore.x,
                                y: rect.y + row
                            }),
                            &f
                        )),
                        if (1..=2).contains(&row) {
                            vec![Action::RestoreRequest(index as u64 + 1)]
                        } else {
                            vec![Action::DialogPick(index)]
                        }
                    );
                    assert_eq!(
                        actions(Router::default().route(
                            click(Point {
                                x: close.x,
                                y: rect.y + row
                            }),
                            &f
                        )),
                        if (1..=2).contains(&row) {
                            vec![Action::ClosePaneRequest(index as u64 + 1)]
                        } else {
                            vec![Action::DialogPick(index)]
                        }
                    );
                }
            }
        }
    }
}

#[test]
fn tab_overflow_arrows_only_appear_when_needed_and_bracket_the_list() {
    use kelpmux::native::{
        ui::TabPosition,
        workspace::{TabTarget, tab_targets},
    };
    for size in [(40, 10), (80, 20), (120, 40), (240, 70)] {
        let position = TabPosition::Left;
        for count in 1..=9 {
            for active in 0..count {
                let mut ws = workspace(size, (3, 3));
                ws.panes.truncate(count);
                ws.ui.config.tab_position = position;
                ws.apply(&Action::Select(active + 1)).unwrap();
                let f = frame(&ws);
                let targets = tab_targets(f.cols, f.rows, &f.ui.config, count, active, 0);
                let tabs: Vec<_> = targets
                    .iter()
                    .filter(|(t, _)| matches!(t, TabTarget::Pane(_)))
                    .collect();
                let overflow = tabs.len() < count;
                assert!(tabs.iter().any(|(t, _)| *t == TabTarget::Pane(active)));
                for (index, (_, rect)) in targets.iter().enumerate() {
                    assert!(rect.x + rect.cols <= f.cols && rect.y + rect.rows <= f.rows);
                    for (_, other) in targets.iter().skip(index + 1) {
                        assert!(
                            rect.x + rect.cols <= other.x
                                || other.x + other.cols <= rect.x
                                || rect.y + rect.rows <= other.y
                                || other.y + other.rows <= rect.y
                        );
                    }
                }
                for direction in [TabTarget::Previous, TabTarget::Next] {
                    let arrow = targets.iter().find(|(t, _)| *t == direction);
                    assert_eq!(arrow.is_some(), overflow);
                    if let Some((_, rect)) = arrow {
                        if position == TabPosition::Left {
                            if direction == TabTarget::Previous || rect.y == 0 {
                                assert!(rect.y < tabs[0].1.y);
                            } else {
                                assert!(
                                    rect.y
                                        >= tabs.last().unwrap().1.y + tabs.last().unwrap().1.rows
                                );
                            }
                        } else if direction == TabTarget::Previous {
                            assert!(rect.x < tabs[0].1.x);
                        } else {
                            assert!(
                                rect.x >= tabs.last().unwrap().1.x + tabs.last().unwrap().1.cols
                            );
                        }
                        assert_eq!(
                            actions(Router::default().route(
                                click(Point {
                                    x: rect.x,
                                    y: rect.y
                                }),
                                &f
                            )),
                            vec![Action::ScrollTabs(if direction == TabTarget::Previous {
                                -1
                            } else {
                                1
                            })]
                        );
                    }
                }
                let new = targets
                    .iter()
                    .find(|(t, _)| *t == TabTarget::New)
                    .unwrap()
                    .1;
                if position == TabPosition::Left {
                    assert!(
                        targets
                            .iter()
                            .any(|(target, rect)| *target != TabTarget::New
                                && rect.contains(Point { x: 1, y: new.y - 1 }))
                    );
                }
            }
        }
    }
}

#[test]
fn neutral_focus_connects_sidebar_divider_regardless_of_legacy_palette() {
    use kelpmux::native::{
        ui::{PALETTE, TabPosition},
        workspace::{TabTarget, tab_number, tab_targets},
    };
    let mut ws = workspace((240, 40), (2, 1));
    ws.ui.config.tab_position = TabPosition::Left;
    ws.apply(&Action::Select(1)).unwrap();
    for color in 0..PALETTE.len() {
        ws.apply(&Action::TabColorSet {
            pane: 1,
            color: color as u8,
        })
        .unwrap();
        {
            let f = frame(&ws);
            let body = f.panes[0].body;
            let tab = tab_targets(f.cols, f.rows, &f.ui.config, 2, 0, 0)
                .into_iter()
                .find(|(t, _)| *t == TabTarget::Pane(0))
                .unwrap()
                .1;
            let number = tab_number(tab);
            assert_eq!(
                f.cells[usize::from(number.y * f.cols + number.x + 4)].bg,
                Color::Rgb(50, 79, 109)
            );
            for y in 0..f.rows - 1 {
                let cell = &f.cells[usize::from(y * f.cols + body.x - 1)];
                assert_eq!(cell.text, if y == f.rows / 2 { "‹" } else { "▎" });
                assert_eq!(cell.fg, Color::Rgb(79, 81, 84));
                assert_eq!(cell.bg, Color::Default);
            }
            assert_eq!(body.x + body.cols, f.cols);
        }
    }
}

#[test]
fn automatic_grid_parking_controls_alert_colors_and_three_row_tabs() {
    use kelpmux::native::{
        ui::TabPosition,
        workspace::{TabTarget, tab_park, tab_targets},
    };
    for size in [(40, 10), (100, 30), (240, 70)] {
        let mut ws = workspace(size, (3, 3));
        ws.ui.config.tab_position = TabPosition::Left;
        let ids: Vec<_> = ws.panes.iter().map(|p| p.id).collect();
        ws.reflow();
        for count in (1..=9).rev() {
            let views = ws.grid_layout();
            assert_eq!(views.iter().filter(|v| v.body.cols > 0).count(), count);
            for view in views.iter().filter(|v| v.body.cols > 0) {
                let end = ws
                    .grid_slots()
                    .iter()
                    .filter(|other| other.y == view.rect.y)
                    .map(|other| other.x + other.cols)
                    .max()
                    .unwrap();
                assert_eq!(end, ws.cols);
                assert!(view.rect.y + view.rect.rows < ws.rows);
            }
            ws.apply(&Action::Park(count as u64)).unwrap();
        }
        assert_eq!(ws.active, 0);
        assert!(ws.terminal_sizes().is_empty());
        ws.apply(&Action::Parked).unwrap();
        let f = frame(&ws);
        assert_eq!(
            actions(Router::default().route(InputEvent::Bytes(b"\r".to_vec()), &f)),
            vec![Action::RestoreRequest(1)]
        );
        ws.apply(&Action::Restore(1)).unwrap();
        // The unparked tab rejoins the tab order last.
        let mut restored_order = ids[1..].to_vec();
        restored_order.push(ids[0]);
        assert_eq!(
            ws.panes.iter().map(|p| p.id).collect::<Vec<_>>(),
            restored_order
        );
        assert_eq!(ws.reading, ReadingMode::Grid);
        ws.apply(&Action::Read(1)).unwrap();
        let f = frame(&ws);
        let tab = tab_targets(f.cols, f.rows, &f.ui.config, 1, 0, 0)
            .into_iter()
            .find(|(t, _)| *t == TabTarget::Pane(0))
            .unwrap()
            .1;
        assert_eq!(tab.rows, 3);
        let park = tab_park(tab);
        assert_eq!(
            actions(Router::default().route(
                click(Point {
                    x: park.x,
                    y: park.y
                }),
                &f
            )),
            vec![Action::ParkRequest(1)]
        );
        let help = f.controls()[3];
        let start = usize::from((help.y + help.rows / 2) * f.cols + help.x);
        let at = start
            + f.cells[start..start + usize::from(help.cols)]
                .iter()
                .position(|cell| cell.text == "?")
                .unwrap();
        assert_eq!(f.cells[at].text, "?");
        assert_eq!(f.cells[at].bg, Color::Rgb(93, 80, 53));
        ws.ui.notifications.push(Notification {
            bell: false,
            id: 1,
            pane: 1,
            title: "Question".into(),
            status: Status::InputNeeded,
            at: 1,
            read: false,
            workspace: "test".into(),
            origin: Some(NotificationOrigin {
                run: "test-run".into(),
                pid: 0,
            }),
        });
        let unread = frame(&ws);
        let alert = start
            + unread.cells[start..start + usize::from(help.cols)]
                .iter()
                .position(|cell| cell.text == kelpmux::native::ui::WAIT_ICON)
                .unwrap();
        assert_eq!(frame(&ws).cells[alert].text, kelpmux::native::ui::WAIT_ICON);
        assert_eq!(frame(&ws).cells[alert].bg, Color::Rgb(93, 80, 53));
        ws.apply(&Action::Acknowledge(1)).unwrap();
        assert_eq!(frame(&ws).cells[at].text, "?");
        assert_eq!(frame(&ws).cells[at].bg, Color::Rgb(93, 80, 53));
    }
}

#[test]
fn settings_zones_radio_values_and_keyboard_focus_remain_usable_on_small_screens() {
    use kelpmux::native::{
        ui::{DialogKind, TabPosition},
        workspace::{config_targets, dialog_bounds_for},
    };
    for size in [(40, 10), (80, 20), (120, 40), (240, 70)] {
        let mut ws = workspace(size, (2, 1));
        ws.ui.config.tab_position = TabPosition::Left;
        ws.apply(&Action::Select(1)).unwrap();
        ws.apply(&Action::Config).unwrap();
        let bounds = dialog_bounds_for(ws.cols, ws.rows, DialogKind::Config);
        assert!(bounds.cols <= 72 && bounds.rows <= 19);
        let targets = config_targets(bounds);
        let configured = frame(&ws);
        for (_, _, rect) in targets.iter().filter(|(_, value, _)| *value == Some(true)) {
            assert_eq!(
                configured.cells[usize::from(rect.y * configured.cols + rect.x)].bg,
                Color::Indexed(238)
            );
        }
        for (_, value, rect) in &targets {
            assert!(rect.x >= bounds.x && rect.x + rect.cols <= bounds.x + bounds.cols);
            assert!(rect.y > bounds.y && rect.y + rect.rows <= bounds.y + bounds.rows);
            if let Some(value) = value {
                let current = ws.ui.config.notification_sound;
                let f = frame(&ws);
                assert_eq!(
                    f.cells[usize::from((rect.y + rect.rows / 2) * f.cols + rect.x + 1)].text,
                    if current == *value { "●" } else { "○" }
                );
                let messages = actions(Router::default().route(
                    click(Point {
                        x: rect.x,
                        y: rect.y,
                    }),
                    &f,
                ));
                if current == *value {
                    assert!(messages.is_empty());
                } else {
                    assert_eq!(messages, vec![Action::NotificationSoundToggle]);
                    for action in messages {
                        ws.apply(&action).unwrap();
                    }
                }
                assert_eq!(ws.ui.config.notification_sound, *value);
                let selected = frame(&ws);
                assert_eq!(
                    selected.cells
                        [usize::from((rect.y + rect.rows / 2) * selected.cols + rect.x + 1)]
                    .text,
                    "●"
                );
                assert!(
                    Router::default()
                        .route(
                            click(Point {
                                x: rect.x,
                                y: rect.y
                            }),
                            &selected
                        )
                        .is_empty()
                );
            }
        }
        ws.apply(&Action::DialogPick(0)).unwrap();
        for (dx, dy, expected) in [(1, 0, 1), (-1, 0, 0), (0, 1, 1), (0, -1, 0)] {
            ws.apply(&Action::DialogNavigate { dx, dy }).unwrap();
            assert_eq!(ws.ui.dialog.unwrap().selection, expected);
        }
        // Section headings and padding must not toggle a value or reach the PTY.
        assert!(
            Router::default()
                .route(
                    click(Point {
                        x: bounds.x + 2,
                        y: bounds.y + 1
                    }),
                    &frame(&ws)
                )
                .is_empty()
        );
        let f = frame(&ws);
        let mut display = Terminal::new(f.cols, f.rows);
        display.feed(&terminal_diff(None, &f));
        assert_eq!(display.snapshot().cells, f.cells);
        ws.apply(&Action::Fullscreen(1)).unwrap();
        ws.apply(&Action::Config).unwrap();
        let f = frame(&ws);
        let on = targets
            .iter()
            .find(|(index, value, _)| *index == 0 && *value == Some(true))
            .unwrap()
            .2;
        for action in actions(Router::default().route(click(Point { x: on.x, y: on.y }), &f)) {
            ws.apply(&action).unwrap();
        }
        assert_eq!(ws.reading, ReadingMode::Fullscreen(1));
        assert!(ws.ui.config.notification_sound);
    }
}

#[test]
fn grid_dimming_is_presentation_only_and_focus_restores_original_application_colors() {
    let mut ws = workspace((180, 50), (2, 1));
    let mut terminal = Terminal::new(20, 3);
    terminal.feed(b"\x1b[38;2;80;200;120m\x1b[48;2;20;40;90mcolored\x1b[0m");
    let screen = terminal.snapshot();
    let screens = BTreeMap::from([(1, screen.clone()), (2, screen.clone())]);
    let original = screens.clone();
    for selected in [1, 2] {
        ws.apply(&Action::Focus(selected)).unwrap();
        let f = compose(&ws, &screens, true, None, 0);
        for view in &f.panes {
            let cell = &f.cells[usize::from(view.body.y * f.cols + view.body.x)];
            if view.pane.id == selected {
                assert_eq!(cell, &screen.cells[0]);
            } else {
                assert_eq!(cell.text, screen.cells[0].text);
                for color in [cell.fg, cell.bg] {
                    assert!(matches!(color, Color::Rgb(r, g, b) if r != g || g != b));
                }
            }
        }
    }
    assert_eq!(screens, original);
}

#[test]
fn grid_header_numbers_park_close_and_footer_have_distinct_targets_without_zoom() {
    use kelpmux::native::workspace::{grid_controls, tab_number};
    let ws = workspace((180, 50), (2, 1));
    let f = frame(&ws);
    for view in &f.panes {
        let id = view.pane.id;
        let header = Rect {
            rows: 1,
            ..view.rect
        };
        let number = tab_number(header);
        let number_cell = &f.cells[usize::from(number.y * f.cols + number.x + 1)];
        assert_eq!(
            number_cell.fg,
            if id == f.active {
                Color::Rgb(220, 221, 221)
            } else {
                Color::Rgb(95, 175, 255)
            }
        );
        let [park, close] = grid_controls(header);
        assert!(!f.cells.iter().any(|cell| cell.text == "⛶"));
        for (control, symbol, color) in [
            (park, "⊟", Color::Rgb(152, 153, 155)),
            (close, "×", Color::Rgb(152, 153, 155)),
        ] {
            let cell = &f.cells[usize::from(control.y * f.cols + control.x + 1)];
            assert_eq!(cell.text, symbol);
            assert_eq!(cell.fg, color);
            for x in control.x..control.x + control.cols {
                assert_eq!(
                    f.cells[usize::from(control.y * f.cols + x)].bg,
                    number_cell.bg
                );
            }
        }
        for (control, expected) in [
            (number, Action::Focus(id)),
            (park, Action::ParkRequest(id)),
            (close, Action::ClosePaneRequest(id)),
        ] {
            assert_eq!(
                actions(Router::default().route(
                    click(Point {
                        x: control.x + 1,
                        y: control.y
                    }),
                    &f
                )),
                vec![expected]
            );
        }
    }
    let parked = f.controls()[2];
    for x in parked.x..parked.x + parked.cols {
        assert_eq!(
            actions(Router::default().route(click(Point { x, y: f.rows - 1 }), &f)),
            vec![Action::Parked]
        );
    }
}

#[test]
fn working_indicators_replay_in_grid_sidebar_folded_and_parked_views() {
    use kelpmux::native::ui::{
        ACTIVITY_INTERVAL_MS, GRID_BALL_FRAMES, SIDEBAR_BALL_FRAMES, SPINNER_FRAMES,
    };
    assert_eq!(ACTIVITY_INTERVAL_MS, 150);
    for mode in 0..4 {
        let mut ws = workspace((180, 50), (2, 1));
        ws.panes[0].status = Status::Working;
        ws.panes[0].title = "Wide 界 title".into();
        if mode == 1 || mode == 3 {
            ws.apply(&Action::Read(1)).unwrap();
        }
        if mode == 2 {
            ws.apply(&Action::Park(1)).unwrap();
            ws.apply(&Action::Parked).unwrap();
        }
        if mode == 3 {
            ws.apply(&Action::ToggleSidebarFold).unwrap();
        }
        let mut terminal = Terminal::new(ws.cols, ws.rows);
        let mut previous = None;
        let mut position = None;
        for tick in 0..=8 {
            let f = compose(&ws, &BTreeMap::new(), true, None, tick);
            let phase = kelpmux::native::ui::activity_phase(tick, if mode == 0 { 3 } else { 1 });
            let glyph = if mode == 0 {
                GRID_BALL_FRAMES[phase % GRID_BALL_FRAMES.len()]
                    .chars()
                    .next()
                    .unwrap()
                    .to_string()
            } else if mode == 1 {
                SIDEBAR_BALL_FRAMES[phase % SIDEBAR_BALL_FRAMES.len()]
                    .chars()
                    .next()
                    .unwrap()
                    .to_string()
            } else {
                SPINNER_FRAMES[phase % SPINNER_FRAMES.len()].into()
            };
            let index = f.cells.iter().position(|c| c.text == glyph).unwrap();
            assert_eq!(*position.get_or_insert(index), index);
            assert_eq!(f.cells[index].width, 1);
            assert_ne!(f.cells[index + 1].width, 0);
            terminal.feed(&terminal_diff(previous.as_ref(), &f));
            assert_eq!(terminal.snapshot().cells, f.cells);
            previous = Some(f);
        }
    }
}

#[test]
fn tabs_keep_name_separate_from_metadata_and_controls_centered() {
    use kelpmux::native::{
        ui::TabPosition,
        workspace::{TabTarget, tab_close, tab_park, tab_targets},
    };
    let position = TabPosition::Left;
    let mut ws = workspace((240, 60), (2, 1));
    ws.ui.config.tab_position = position;
    ws.panes[0].title = "Conversation has room".into();
    ws.panes[0].cwd = "/repos/project".into();
    ws.apply(&Action::Read(1)).unwrap();
    let f = frame(&ws);
    let targets = tab_targets(f.cols, f.rows, &f.ui.config, 2, 0, 0);
    let tab = targets
        .iter()
        .find(|(target, _)| *target == TabTarget::Pane(0))
        .unwrap()
        .1;
    assert_eq!(tab.rows, if position == TabPosition::Left { 3 } else { 2 });
    let row: String = f.cells[usize::from((tab.y + 1) * f.cols + tab.x)
        ..usize::from((tab.y + 1) * f.cols + tab.x + tab.cols)]
        .iter()
        .map(|cell| cell.text.as_str())
        .collect();
    assert!(row.contains("Conversation has room"));
    let close = tab_close(tab);
    let park = tab_park(tab);
    assert_eq!(close.x + close.cols, tab.x + tab.cols);
    assert_eq!(park.x + park.cols, close.x);
    assert_eq!(close.y, tab.y);
    assert_eq!(park.y, tab.y);
    if position == TabPosition::Left {
        assert_eq!(close.x + close.cols, ws.layout()[0].body.x - 1);
        let start = usize::from(close.y * f.cols + close.x);
        assert_eq!(f.cells[start].text, " ");
        assert_eq!(f.cells[start + 1].text, "×");
        assert_eq!(f.cells[start + 2].text, " ");
        let end = targets
            .iter()
            .filter_map(|(target, rect)| {
                matches!(target, TabTarget::Pane(_)).then_some(rect.y + rect.rows)
            })
            .max()
            .unwrap();
        assert_eq!(
            targets
                .iter()
                .find(|(target, _)| *target == TabTarget::New)
                .unwrap()
                .1
                .y,
            end
        );
    }
}

#[test]
fn tab_surfaces_follow_dark_and_light_backgrounds_without_repainting_terminal_defaults() {
    use kelpmux::native::{
        ui::TabPosition,
        workspace::{TabTarget, tab_number, tab_targets},
    };
    let position = TabPosition::Left;
    for (background, expected, light) in [
        ([12, 18, 24], Color::Rgb(21, 27, 33), false),
        ([246, 244, 240], Color::Rgb(236, 234, 230), true),
    ] {
        let mut ws = workspace((240, 60), (2, 1));
        ws.ui.config.tab_position = position;
        ws.ui.terminal_theme[1] = Some(background);
        ws.panes[0].title = "shell".into();
        ws.panes[1].status = Status::Working;
        ws.apply(&Action::Read(1)).unwrap();
        let f = frame(&ws);
        let point = Point {
            x: 0,
            y: f.rows / 2,
        };
        assert_eq!(
            f.cells[usize::from(point.y * f.cols + point.x)].bg,
            expected
        );
        let new = tab_targets(f.cols, f.rows, &f.ui.config, 2, 0, 0)
            .into_iter()
            .find(|(target, _)| *target == TabTarget::New)
            .unwrap()
            .1;
        let offset = 4;
        let [r, g, b] = background.map(|value| {
            if light {
                (u16::from(value) * (100 - offset) / 100) as u8
            } else {
                ((u16::from(value) * (100 - offset) + 255 * offset) / 100) as u8
            }
        });
        assert_eq!(
            f.cells[usize::from(new.y * f.cols + new.x)].bg,
            Color::Rgb(r, g, b)
        );
        let inactive = tab_targets(f.cols, f.rows, &f.ui.config, 2, 0, 0)
            .into_iter()
            .find(|(target, _)| *target == TabTarget::Pane(1))
            .unwrap()
            .1;
        let selected = tab_targets(f.cols, f.rows, &f.ui.config, 2, 0, 0)
            .into_iter()
            .find(|(target, _)| *target == TabTarget::Pane(0))
            .unwrap()
            .1;
        let title_start = usize::from((selected.y + 1) * f.cols + selected.x + 2);
        let title = &f.cells[title_start..title_start + 5];
        assert_eq!(
            title
                .iter()
                .map(|cell| cell.text.as_str())
                .collect::<String>(),
            "shell"
        );
        assert!(title.iter().all(|cell| cell.italic));
        let divider = Point {
            x: f.panes[0].body.x - 1,
            y: 0,
        };
        let selected_channels: [u8; 3] = std::array::from_fn(|i| {
            ((u16::from(background[i]) * 66 + u16::from([95u8, 175, 255][i]) * 34) / 100) as u8
        });
        let selected_bg = Color::Rgb(
            selected_channels[0],
            selected_channels[1],
            selected_channels[2],
        );
        assert_eq!(title[0].bg, selected_bg);
        if position == TabPosition::Left {
            assert_eq!(
                f.cells[usize::from(divider.y * f.cols + divider.x)].fg,
                Color::Rgb(
                    ((u16::from(background[0]) * 77 + if light { 0 } else { 255 * 23 }) / 100)
                        as u8,
                    ((u16::from(background[1]) * 77 + if light { 0 } else { 255 * 23 }) / 100)
                        as u8,
                    ((u16::from(background[2]) * 77 + if light { 0 } else { 255 * 23 }) / 100)
                        as u8
                )
            );
        } else {
            assert_eq!(
                f.cells[usize::from(inactive.y * f.cols + inactive.x)].bg,
                expected
            );
        }
        let number = tab_number(inactive);
        assert_eq!(
            f.cells[usize::from(number.y * f.cols + number.x + 1)].fg,
            Color::Rgb(95, 175, 255)
        );
        let ball = f.cells.iter().find(|cell| cell.text == "●").unwrap();
        assert_eq!(ball.fg, Color::Rgb(155, 205, 185));
        let body = f.panes.iter().find(|view| view.pane.id == 1).unwrap().body;
        assert_eq!(
            f.cells[usize::from(body.y * f.cols + body.x)].bg,
            Color::Default
        );
        ws.apply(&Action::Park(1)).unwrap();
        ws.apply(&Action::Park(2)).unwrap();
        ws.apply(&Action::Parked).unwrap();
        let parked = frame(&ws);
        let bounds = kelpmux::native::workspace::dialog_bounds_for(
            parked.cols,
            parked.rows,
            kelpmux::native::ui::DialogKind::Parked,
        );
        let card = kelpmux::native::workspace::parked_cards(bounds, 0, 2)[1].1;
        let title = &parked.cells[usize::from((card.y + 1) * parked.cols + card.x + 8)];
        assert_eq!(title.fg, Color::Indexed(231));
        assert_eq!(
            parked.cells[usize::from((card.y + 1) * parked.cols + card.x + 6)].fg,
            Color::Rgb(155, 205, 185)
        );
    }
}

#[test]
fn sidebar_status_controls_and_metrics_leave_the_last_terminal_row_usable() {
    use kelpmux::native::{
        ui::TabPosition,
        workspace::{TabTarget, sidebar_width, tab_targets},
    };
    for size in [(40, 10), (120, 40), (240, 60)] {
        let position = TabPosition::Left;
        let mut ws = workspace(size, (3, 3));
        ws.ui.config.tab_position = position;
        ws.ui.vitals = vec![
            ("cpu ▂ 51%".into(), 114),
            ("mem ▄ 100%".into(), 141),
            ("swap ▁ 0%".into(), 73),
            ("disk".into(), 222),
            ("◔ 20%".into(), 222),
            ("● 95%".into(), 196),
            ("2026-10-21".into(), 39),
            ("12:34".into(), 250),
        ];
        ws.panes[8].title = "Shell".into();
        ws.apply(&Action::Read(9)).unwrap();
        let body = ws
            .layout()
            .into_iter()
            .find(|view| view.pane.id == 9)
            .unwrap()
            .body;
        let mut terminal = Terminal::new(body.cols, body.rows);
        terminal.feed(format!("\x1b[{};1Hlast row", body.rows).as_bytes());
        let f = compose(
            &ws,
            &BTreeMap::from([(9, terminal.snapshot())]),
            true,
            None,
            0,
        );
        assert_eq!(body.y + body.rows == f.rows, position == TabPosition::Left);
        assert_eq!(
            f.cells[usize::from((body.y + body.rows - 1) * f.cols + body.x)].text,
            "l"
        );
        for (rect, expected) in f.controls().into_iter().zip([
            Action::Config,
            Action::Read(9),
            Action::Parked,
            Action::Help,
        ]) {
            assert_eq!(rect.rows, 1);
            for y in rect.y..rect.y + rect.rows {
                assert_eq!(
                    actions(Router::default().route(click(Point { x: rect.x, y }), &f)),
                    vec![expected.clone()]
                );
            }
            assert!(!body.contains(Point {
                x: rect.x,
                y: rect.y
            }));
            assert_eq!(
                actions(Router::default().route(
                    click(Point {
                        x: rect.x,
                        y: rect.y
                    }),
                    &f
                )),
                vec![expected]
            );
        }
        if position == TabPosition::Left {
            let status_top = f.rows - kelpmux::native::workspace::sidebar_status_rows(f.rows);
            let width = sidebar_width(f.cols) - 1;
            let utility: String = (status_top..f.rows)
                .flat_map(|y| {
                    f.cells[usize::from(y * f.cols)..usize::from(y * f.cols + width)]
                        .iter()
                        .map(|cell| cell.text.as_str())
                })
                .collect();
            assert!(!utility.contains('^'));
            assert!(!utility.contains("12:34") && !utility.contains("2026-10-21"));
            if f.rows >= 24 {
                for (offset, label, value, color) in [
                    (1, "CPU", "51%", 114),
                    (2, "Memory", "100%", 141),
                    (3, "Swap", "0%", 73),
                ] {
                    let start = usize::from((status_top + offset) * f.cols);
                    let row: String = f.cells[start..start + usize::from(width)]
                        .iter()
                        .map(|cell| cell.text.as_str())
                        .collect();
                    assert!(row.trim_start().starts_with(label), "{row:?}");
                    assert!(row.trim_end().ends_with(value), "{row:?}");
                    assert_eq!(
                        f.cells[start + usize::from(width - 2)].fg,
                        Color::Indexed(color)
                    );
                }
                for (offset, value) in [(1, " 51%"), (2, "100%"), (3, "  0%")] {
                    let start = usize::from((status_top + offset) * f.cols + width - 5);
                    assert_eq!(
                        f.cells[start..start + 4]
                            .iter()
                            .map(|cell| cell.text.as_str())
                            .collect::<String>(),
                        value
                    );
                }
                let start = usize::from((status_top + 4) * f.cols);
                let disks = [start, start + usize::from(f.cols)]
                    .into_iter()
                    .flat_map(|start| f.cells[start..start + usize::from(width)].iter())
                    .map(|cell| cell.text.as_str())
                    .collect::<String>();
                assert!(disks.contains("20%") && disks.contains("95%"));
                let start = usize::from((status_top + 4) * f.cols);
                assert!(
                    f.cells[start..start + usize::from(width)]
                        .iter()
                        .any(|cell| cell.text != " " && cell.fg == Color::Indexed(196))
                );
                for (control, background) in f.controls().into_iter().zip([
                    Color::Rgb(36, 80, 111),
                    Color::Rgb(70, 85, 106),
                    Color::Rgb(81, 72, 95),
                    Color::Rgb(93, 80, 53),
                ]) {
                    for x in control.x..control.x + control.cols {
                        assert_eq!(f.cells[usize::from(control.y * f.cols + x)].bg, background);
                    }
                }
                let notice = compose(
                    &ws,
                    &BTreeMap::new(),
                    true,
                    Some("Waiting for the workspace to reconnect safely"),
                    0,
                );
                for control in f.controls() {
                    let start = usize::from(control.y * f.cols + control.x);
                    assert_eq!(
                        &notice.cells[start..start + usize::from(control.cols)],
                        &f.cells[start..start + usize::from(control.cols)]
                    );
                }
                let mut display = Terminal::new(notice.cols, notice.rows);
                display.feed(&terminal_diff(None, &notice));
                assert_eq!(display.snapshot().cells, notice.cells);
            }
            let [config, mode, parked, help] = f.controls();
            for (left, right) in [(mode, config), (parked, help)] {
                assert_eq!(left.x, 0);
                assert_eq!(left.x + left.cols, right.x);
                assert_eq!(right.x + right.cols, width);
            }
            let minimum = (size.0 / 5).clamp(kelpmux::native::ui::MIN_SIDEBAR_COLUMNS, 28);
            assert!((minimum..=minimum * 6 / 5).contains(&sidebar_width(size.0)));
            let targets = tab_targets(f.cols, f.rows, &f.ui.config, 9, 8, 0);
            for (target, rect) in &targets {
                if matches!(target, TabTarget::Pane(_) | TabTarget::New) {
                    assert_eq!(rect.rows, 3);
                }
                for control in f.controls() {
                    if *target == TabTarget::Parked {
                        continue;
                    }
                    assert!(
                        !(rect.x < control.x + control.cols
                            && control.x < rect.x + rect.cols
                            && rect.y < control.y + control.rows
                            && control.y < rect.y + rect.rows),
                        "{target:?} overlaps a control"
                    );
                }
            }
            let new = targets
                .iter()
                .find(|(target, _)| *target == TabTarget::New)
                .unwrap()
                .1;
            assert_eq!(
                f.cells[usize::from((new.y + 1) * f.cols + new.x + (new.cols - 11) / 2 + 1)].text,
                "+"
            );
            assert_eq!(
                f.cells[usize::from((new.y + 1) * f.cols + new.x + 1)].text,
                "─"
            );
            for y in new.y..new.y + new.rows {
                for x in new.x..new.x + new.cols {
                    let cell = &f.cells[usize::from(y * f.cols + x)];
                    assert_eq!(cell.bg, f.cells[usize::from(status_top * f.cols)].bg);
                    assert!(!cell.bold);
                }
            }
            let tab = targets
                .iter()
                .find(|(target, _)| *target == TabTarget::Pane(8))
                .unwrap()
                .1;
            let title_start = usize::from((tab.y + 1) * f.cols + tab.x + 2);
            let title = &f.cells[title_start..title_start + 5];
            assert_eq!(
                title
                    .iter()
                    .map(|cell| cell.text.as_str())
                    .collect::<String>(),
                "shell"
            );
            assert!(
                title
                    .iter()
                    .all(|cell| cell.italic && cell.fg == Color::Rgb(152, 153, 155))
            );
        }
        let mut display = Terminal::new(f.cols, f.rows);
        display.feed(&terminal_diff(None, &f));
        assert_eq!(display.snapshot().cells, f.cells);
    }
}

#[test]
fn footer_parked_help_order_has_no_new_tab_button() {
    for size in [(40, 10), (120, 40)] {
        for count in [0, 1, 9] {
            let mut ws = workspace(size, (3, 3));
            for pane in ws.panes.iter_mut().take(count) {
                pane.parked = true;
            }
            ws.active = if count == 9 { 0 } else { count as u64 + 1 };
            ws.reflow();
            let f = frame(&ws);
            let parked = f.controls()[2];
            let help = f.controls()[3];
            let footer: String = f.cells[usize::from(parked.y * f.cols)..]
                .iter()
                .map(|cell| cell.text.as_str())
                .collect();
            assert_eq!(
                footer.contains("+ New"),
                ws.active == 0 && !f.sidebar_status()
            );
            assert!(!footer.contains("(0)"));
            let label_y = parked.y + parked.rows / 2;
            let label: String = f.cells[usize::from(label_y * f.cols + parked.x)
                ..usize::from(label_y * f.cols + parked.x + parked.cols)]
                .iter()
                .map(|cell| cell.text.as_str())
                .collect();
            let expected = if f.sidebar_status() && parked.cols < 12 {
                if count == 0 {
                    " ⊟ ".into()
                } else {
                    format!(" ⊟ ({count}) ")
                }
            } else if count == 0 {
                " ⊟ Parked ".into()
            } else {
                format!(" ⊟ Parked ({count}) ")
            };
            if f.sidebar_status() {
                assert_eq!(
                    label.split_whitespace().collect::<Vec<_>>(),
                    expected.split_whitespace().collect::<Vec<_>>()
                );
            } else {
                assert_eq!(label, expected);
            }
            assert_eq!(parked.x, if f.sidebar_status() { 0 } else { 18 });
            if f.sidebar_status() {
                assert_eq!(parked.x + parked.cols, help.x);
                assert_eq!(f.controls()[0].x, help.x);
            } else {
                assert_eq!(parked.x + parked.cols, help.x);
            }
            for x in parked.x..parked.x + parked.cols {
                assert_eq!(
                    f.cells[usize::from(parked.y * f.cols + x)].bg,
                    if f.sidebar_status() {
                        Color::Rgb(81, 72, 95)
                    } else {
                        Color::Indexed(kelpmux::native::ui::PARKED_BG)
                    }
                );
                assert_eq!(
                    actions(Router::default().route(click(Point { x, y: parked.y }), &f)),
                    vec![Action::Parked]
                );
            }
            assert_eq!(
                actions(Router::default().route(
                    click(Point {
                        x: parked.x,
                        y: parked.y
                    }),
                    &f
                )),
                vec![Action::Parked]
            );
            assert_eq!(
                actions(Router::default().route(
                    click(Point {
                        x: help.x,
                        y: help.y
                    }),
                    &f
                )),
                vec![Action::Help]
            );
        }
    }
}

#[test]
fn empty_parked_list_has_a_centered_explanation_and_matching_header_without_table_columns() {
    use kelpmux::native::{
        ui::{DialogKind, PARKED_BG},
        workspace::{dialog_bounds_for, parked_button},
    };
    for size in [(40, 10), (120, 40), (240, 70)] {
        let mut ws = workspace(size, (1, 1));
        let original = frame(&ws);
        ws.apply(&Action::Parked).unwrap();
        let f = frame(&ws);
        let bounds = dialog_bounds_for(f.cols, f.rows, DialogKind::Parked);
        let footer = parked_button(f.rows, 0);
        assert_eq!(
            f.cells[usize::from(bounds.y * f.cols + bounds.x)].bg,
            Color::Indexed(24)
        );
        assert_eq!(
            original.cells[usize::from(footer.y * f.cols + footer.x)].bg,
            Color::Indexed(PARKED_BG)
        );
        let text: String = f.cells.iter().map(|cell| cell.text.as_str()).collect();
        assert!(text.contains("No parked tabs"));
        assert!(text.contains("Park tabs to keep jobs running."));
        let row = bounds.y + bounds.rows / 2;
        let x = bounds.x + 2 + (bounds.cols - 4 - 14) / 2;
        assert_eq!(f.cells[usize::from(row * f.cols + x)].text, "N");
        assert_eq!(
            actions(Router::default().route(InputEvent::Bytes(vec![27]), &f)),
            vec![Action::DialogClose]
        );
        for (action, title) in [
            (Action::Recovery, "No closed tabs"),
            (Action::Agents(AgentFilter::All), "No running agents"),
            (
                Action::Agents(AgentFilter::Attention),
                "No agents need attention",
            ),
            (Action::Agents(AgentFilter::Finished), "No finished agents"),
        ] {
            ws.apply(&action).unwrap();
            let f = frame(&ws);
            let text: String = f.cells.iter().map(|cell| cell.text.as_str()).collect();
            assert!(text.contains(title) && text.contains("Esc to close"));
            assert!(!text.contains("Agent/App") && !text.contains("Location"));
            let x = bounds.x + 2 + (bounds.cols - 4 - title.len() as u16) / 2;
            assert_eq!(f.cells[usize::from(row * f.cols + x)].text, "N");
        }
    }
}

#[test]
fn status_popup_metrics_clicks_views_search_and_small_screen_replay() {
    use kelpmux::native::{
        status::{self, Process, Snapshot, Sort, View},
        ui::{DialogKind, TabPosition},
        workspace::sidebar_status_rows,
    };
    for size in [(40, 10), (80, 24), (160, 50)] {
        let position = TabPosition::Left;
        let mut ws = workspace(size, (1, 1));
        ws.ui.config.tab_position = position;
        ws.apply(&Action::Select(1)).unwrap();
        ws.ui.vitals = vec![
            ("cpu ▂ 51%".into(), 114),
            ("mem ▄ 70%".into(), 141),
            ("disk".into(), 222),
            ("◔ 20%".into(), 222),
            ("12:34".into(), 250),
        ];
        let f = frame(&ws);
        let point = if f.sidebar_status() {
            let reserved = sidebar_status_rows(f.rows);
            Point {
                x: 1,
                y: f.rows - reserved + u16::from(reserved >= 9),
            }
        } else {
            Point {
                x: f.footer_cols() + 1,
                y: f.rows - 1,
            }
        };
        assert_eq!(
            actions(Router::default().route(click(point), &f)),
            vec![Action::StatusOpen(Sort::Cpu)]
        );
        ws.apply(&Action::StatusOpen(Sort::Cpu)).unwrap();
        ws.ui.status = Snapshot {
            ready: true,
            cpus: vec![51, 100, 0, 25],
            memory_total: 1024 * 1024 * 1024,
            memory_used: 500 * 1024 * 1024,
            load: "0.1 0.2 0.3".into(),
            processes: (1..=100)
                .map(|pid| Process {
                    pid,
                    cpu: Some(pid * 10),
                    command: format!("/usr/bin/worker{pid}"),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        for view in [View::Main, View::Io] {
            ws.apply(&Action::StatusView(view)).unwrap();
            let f = frame(&ws);
            let bounds = status::bounds(f.cols, f.rows);
            assert!(bounds.x >= 5 && bounds.y >= 2);
            assert!(f.cols - bounds.x - bounds.cols >= 5);
            assert!(f.rows - bounds.y - bounds.rows >= 2);
            assert_eq!(ws.ui.dialog.unwrap().kind, DialogKind::Status);
            assert_eq!(
                f.cells[usize::from(bounds.y * f.cols + bounds.x + 1)].text,
                "S"
            );
            let mut terminal = Terminal::new(f.cols, f.rows);
            terminal.feed(&terminal_diff(None, &f));
            assert_eq!(terminal.snapshot().cells, f.cells);
            let mut router = Router::default();
            ws.apply(&Action::StatusScroll(i16::MAX)).unwrap();
            let last = ws.ui.status_offset;
            assert!(last > 0);
            ws.apply(&Action::StatusScroll(-1)).unwrap();
            assert_eq!(ws.ui.status_offset, last - 1);
            for key in [b"\x1b[A".as_slice(), b"\x1b[B", b"\x1b[5~", b"\t"] {
                assert!(
                    router
                        .route(InputEvent::Bytes(key.to_vec()), &f)
                        .iter()
                        .all(|message| matches!(message, UiMessage::Action(_)))
                );
            }
            let query_actions = actions(router.route(InputEvent::Bytes(b"/worker99".to_vec()), &f));
            assert_eq!(query_actions, vec![Action::StatusQuery("worker99".into())]);
            let mut fragmented = Router::default();
            fragmented.route(InputEvent::Bytes(b"/".to_vec()), &f);
            assert!(
                fragmented
                    .route(InputEvent::Bytes(vec![0xc3]), &f)
                    .is_empty()
            );
            assert_eq!(
                actions(fragmented.route(InputEvent::Bytes(vec![0xa9]), &f)),
                vec![Action::StatusQuery("é".into())]
            );
            assert_eq!(
                actions(fragmented.route(InputEvent::Bytes(b"x".to_vec()), &f)),
                vec![Action::StatusQuery("éx".into())]
            );
            assert_eq!(
                actions(fragmented.route(InputEvent::Paste(b"yz".to_vec()), &f)),
                vec![Action::StatusQuery("éxyz".into())]
            );
            for action in query_actions {
                ws.apply(&action).unwrap();
            }
            assert_eq!(
                status::processes(&ws.ui.status, &ws.ui.status_query, Sort::Cpu, true).len(),
                1
            );
            assert_eq!(
                actions(router.route(InputEvent::Bytes(b"\x1b".to_vec()), &f)),
                vec![Action::DialogClose]
            );
            let mut observer = f.clone();
            observer.controller = false;
            assert!(
                Router::default()
                    .route(
                        click(Point {
                            x: bounds.x,
                            y: bounds.y
                        }),
                        &observer
                    )
                    .is_empty()
            );
            ws.ui.status_query.clear();
        }
        ws.apply(&Action::DialogClose).unwrap();
        assert_eq!(ws.reading, ReadingMode::Tabs(1));
    }
}

#[test]
fn closing_status_consumes_the_mouse_release_before_the_app_can_receive_it() {
    use kelpmux::native::status::Sort;
    let mut ws = workspace((120, 40), (1, 1));
    ws.apply(&Action::Select(1)).unwrap();
    ws.apply(&Action::StatusOpen(Sort::Cpu)).unwrap();
    let f = frame(&ws);
    let mut router = Router::default();
    let point = Point { x: 0, y: 0 };
    assert_eq!(
        actions(router.route(click(point), &f)),
        vec![Action::DialogClose]
    );
    ws.apply(&Action::DialogClose).unwrap();
    let mut closed = frame(&ws);
    closed.panes[0].modes.mouse_click = true;
    assert!(
        router
            .route(
                InputEvent::Mouse(MouseEvent {
                    position: point,
                    kind: MouseKind::Release,
                    button: 0,
                    shift: false,
                    alt: false,
                    ctrl: false
                }),
                &closed
            )
            .is_empty()
    );
    assert_eq!(
        kelpmux::native::status::metric_target(
            &closed,
            Point {
                x: closed.cols,
                y: closed.rows - 1
            }
        ),
        None
    );
}

#[test]
fn wheel_scrolls_tab_lists_without_switching_the_active_shell() {
    use kelpmux::native::{
        ui::TabPosition,
        workspace::{TabTarget, tab_bar_area, tab_targets},
    };
    let position = TabPosition::Left;
    let mut ws = workspace((80, 24), (5, 4));
    ws.ui.config.tab_position = position;
    ws.apply(&Action::Read(1)).unwrap();
    let original_sizes = ws.terminal_sizes();
    let visible = |ws: &Workspace| {
        tab_targets(
            ws.cols,
            ws.rows,
            &ws.ui.config,
            20,
            ws.ui.tab_scroll_anchor.unwrap_or(0),
            0,
        )
        .into_iter()
        .filter_map(|(target, rect)| {
            if let TabTarget::Pane(index) = target {
                Some((index, rect))
            } else {
                None
            }
        })
        .collect::<Vec<_>>()
    };
    assert_eq!(visible(&ws)[0].0, 0);
    for step in 0..30 {
        let f = frame(&ws);
        let area = tab_bar_area(f.cols, f.rows, &f.ui.config);
        let events = actions(Router::default().route(
            InputEvent::Mouse(MouseEvent {
                position: Point {
                    x: area.x + 1,
                    y: area.y,
                },
                kind: MouseKind::WheelDown,
                button: 0,
                shift: false,
                alt: false,
                ctrl: false,
            }),
            &f,
        ));
        assert_eq!(events, vec![Action::ScrollTabs(1)]);
        ws.apply(&events[0]).unwrap();
        assert_eq!(ws.active, 1);
        assert_eq!(ws.reading, ReadingMode::Tabs(1));
        assert_eq!(ws.terminal_sizes(), original_sizes);
        assert_eq!(visible(&ws)[0].0, (step + 1).min(20 - visible(&ws).len()));
    }
    let (index, rect) = visible(&ws)[0];
    let events = actions(Router::default().route(
        click(Point {
            x: rect.x + 2,
            y: rect.y + 1,
        }),
        &frame(&ws),
    ));
    assert_eq!(events, vec![Action::Focus(index as u64 + 1)]);
    ws.apply(&events[0]).unwrap();
    assert_eq!(ws.active, index as u64 + 1);
    assert!(ws.ui.tab_scroll_anchor.is_some()); // Focusing a visible row must not move it under the pointer.
    let mut one = workspace((80, 24), (1, 1));
    one.ui.config.tab_position = position;
    one.apply(&Action::Read(1)).unwrap();
    one.apply(&Action::ScrollTabs(1)).unwrap();
    assert_eq!(one.active, 1);
    assert!(one.ui.tab_scroll_anchor.is_none());
}

#[test]
fn tab_stripes_preserve_folder_labels_and_fill_adjacent_clickable_entries() {
    use kelpmux::native::{
        ui::TabPosition,
        workspace::{TabTarget, tab_targets},
    };
    let position = TabPosition::Left;
    let mut ws = workspace((160, 50), (2, 2));
    ws.ui.config.tab_position = position;
    ws.panes
        .iter_mut()
        .for_each(|pane| pane.cwd = "/work/project".into());
    ws.apply(&Action::Read(1)).unwrap();
    let f = frame(&ws);
    let tabs: Vec<_> = tab_targets(f.cols, f.rows, &f.ui.config, 4, 0, 0)
        .into_iter()
        .filter_map(|(target, rect)| matches!(target, TabTarget::Pane(_)).then_some(rect))
        .collect();
    assert_eq!(tabs.len(), 4);
    for (index, rect) in tabs.iter().enumerate() {
        if position == TabPosition::Left {
            let start = usize::from((rect.y + rect.rows - 1) * f.cols + rect.x + 1);
            let cells = &f.cells[start..start + usize::from(rect.cols - 2)];
            let text: String = cells.iter().map(|cell| cell.text.as_str()).collect();
            assert!(text.contains("project"));
            assert!(cells.iter().all(|cell| !cell.underline));
            assert_eq!(
                f.cells[usize::from(rect.y * f.cols)].bg,
                match index {
                    0 => Color::Rgb(50, 79, 109),
                    1 | 3 => Color::Rgb(38, 41, 45),
                    _ => Color::Rgb(58, 61, 64),
                }
            );
            if index > 0 {
                assert_eq!(rect.y, tabs[index - 1].y + tabs[index - 1].rows);
            }
        } else if index > 0 {
            for y in rect.y..rect.y + rect.rows {
                let cell = &f.cells[usize::from(y * f.cols + rect.x)];
                assert_eq!(cell.text, "▎");
                assert_eq!(cell.fg, Color::Indexed(238));
            }
        }
        assert_eq!(
            actions(Router::default().route(
                click(Point {
                    x: rect.x,
                    y: rect.y
                }),
                &f
            )),
            vec![Action::Focus(index as u64 + 1)]
        );
    }
    let mut terminal = Terminal::new(f.cols, f.rows);
    terminal.feed(&terminal_diff(None, &f));
    assert_eq!(terminal.snapshot().cells, f.cells);
}

#[test]
fn large_workspaces_cycle_tabs_and_grid_pages_without_application_input() {
    let mut ws = workspace((40, 10), (4, 3));
    ws.active = 1;
    ws.reflow();
    for (key, expected) in [
        (b"\x02\x1b[6~".as_slice(), 10),
        (b"\x02\t".as_slice(), 11),
        (b"\x02\x1b[Z".as_slice(), 10),
        (b"\x02\x1b[5~".as_slice(), 1),
    ] {
        let f = frame(&ws);
        let events = actions(Router::default().route(InputEvent::Bytes(key.to_vec()), &f));
        assert_eq!(events, vec![Action::Focus(expected)]);
        ws.apply(&events[0]).unwrap();
        assert_eq!(ws.reading, ReadingMode::Grid);
        let f = frame(&ws);
        assert!(
            f.panes
                .iter()
                .any(|view| view.pane.id == expected && view.body.cols > 0)
        );
        let mut terminal = Terminal::new(f.cols, f.rows);
        terminal.feed(&terminal_diff(None, &f));
        assert_eq!(terminal.snapshot().cells, f.cells);
    }
    let mut observer = frame(&ws);
    observer.controller = false;
    assert!(
        Router::default()
            .route(InputEvent::Bytes(b"\x02\t".to_vec()), &observer)
            .is_empty()
    );
}

#[test]
fn status_summary_uses_equal_columns_paired_disks_and_complete_pids() {
    use kelpmux::native::status::{self, Disk, Process, Snapshot, Sort};
    for size in [(80, 30), (120, 40), (240, 70)] {
        let mut ws = workspace(size, (1, 1));
        ws.apply(&Action::StatusOpen(Sort::Cpu)).unwrap();
        ws.ui.vitals = vec![("2026-10-22".into(), 39), ("12:34 PDT".into(), 250)];
        ws.ui.status = Snapshot {
            ready: true,
            cpus: vec![0, 51, 100, 25],
            memory_used: 50,
            memory_total: 100,
            swap_used: 25,
            swap_total: 100,
            processes: vec![Process {
                pid: u32::MAX,
                user: "tester".into(),
                command: "worker".into(),
                ..Default::default()
            }],
            disks: vec![
                Disk {
                    mount: "/".into(),
                    used: 20,
                    total: 100,
                    available: 75,
                    percent: 20,
                },
                Disk {
                    mount: "/data".into(),
                    used: 90,
                    total: 100,
                    available: 8,
                    percent: 90,
                },
            ],
            ..Default::default()
        };
        let f = frame(&ws);
        let bounds = status::bounds(f.cols, f.rows);
        let height = status::summary_height(bounds, &ws.ui.status);
        assert_eq!(
            height,
            if size.0 >= 120 {
                status::summary_detail_rows(bounds) as u16
            } else {
                12
            }
        );
        let row_text = |y: u16| {
            f.cells[usize::from(y * f.cols + bounds.x + 1)
                ..usize::from(y * f.cols + bounds.x + bounds.cols - 1)]
                .iter()
                .map(|cell| cell.text.as_str())
                .collect::<String>()
        };
        for y in bounds.y + 1..bounds.y + 1 + height {
            assert!(!row_text(y).trim().is_empty(), "empty metric row {y}");
        }
        let date_row = (bounds.y + 1..bounds.y + 1 + height)
            .map(row_text)
            .find(|row| row.contains("2026-10-22"))
            .unwrap();
        assert!(date_row.contains("2026-10-22 12:34 PDT"));
        assert!(
            (bounds.y + 1..bounds.y + 1 + height).any(|y| row_text(y).contains("Uptime 0d 00:00"))
        );
        let tabs_y = bounds.y + 1 + height;
        assert!(row_text(tabs_y).trim_start().starts_with("Main"));
        assert!(row_text(status::table_y(bounds, &ws.ui.status)).contains("CPU%"));
        if size.0 >= 120 {
            assert!(
                row_text(status::table_y(bounds, &ws.ui.status) + 1)
                    .starts_with("4294967295 tester")
            );
        }
        let meter_width = status::summary_column_width(bounds);
        for (index, color, percent) in [
            (0, 114, 0u16),
            (1, 114, 51),
            (2, 114, 100),
            (4, 141, 50),
            (5, 73, 25),
        ] {
            let (row, column) = if status::summary_columns(bounds) == 3 {
                (index / 2, index % 2)
            } else {
                (index, 0)
            };
            let start = usize::from(
                (bounds.y + 1 + row) * f.cols + bounds.x + 1 + column * (meter_width + 2),
            );
            let cells = &f.cells[start..start + usize::from(meter_width)];
            let text: String = cells.iter().map(|cell| cell.text.as_str()).collect();
            assert!(!text.contains(['█', '░']));
            let left = cells.iter().position(|cell| cell.text == "[").unwrap();
            let right = cells.iter().position(|cell| cell.text == "]").unwrap();
            assert_eq!(right, cells.len() - 1);
            let reading = format!("{percent:>3}%");
            assert!(text.contains(&reading));
            let value_width = if meter_width >= 21 && index == 4 {
                " 50% 50B/100B".len()
            } else if meter_width >= 21 && index == 5 {
                " 25% 25B/100B".len()
            } else {
                reading.len()
            };
            let visible_width = right - left - 1 - value_width;
            let filled = cells.iter().filter(|cell| cell.text == "|").count();
            assert!(visible_width >= 1);
            assert_eq!(
                filled,
                (((right - left - 1) * usize::from(percent) + 50) / 100).min(visible_width)
            );
            assert!(
                cells
                    .iter()
                    .filter(|cell| cell.text == "|")
                    .all(|cell| cell.fg == Color::Indexed(color))
            );
        }
        if size.0 >= 120 {
            let right = bounds.x + 1 + 2 * (meter_width + 2);
            let start = usize::from((bounds.y + 1) * f.cols + right);
            let text = f.cells[start..start + 5]
                .iter()
                .map(|cell| cell.text.as_str())
                .collect::<String>();
            assert_eq!(text, "Load ");
            let disk_row = row_text(bounds.y + 4);
            assert!(disk_row.starts_with("/ [") && disk_row.contains("20% (75B/100B)"));
            assert!(row_text(tabs_y).trim_end().ends_with("Tasks 0 (0 running)"));
            let start = usize::from((bounds.y + 4) * f.cols + bounds.x + 1 + meter_width + 2);
            let disk: String = f.cells[start..start + usize::from(meter_width)]
                .iter()
                .map(|cell| cell.text.as_str())
                .collect();
            assert!(disk.starts_with("/data [") && disk.contains("90% (8B/100B)"));
            assert!(height < 12);
        }
        let mut terminal = Terminal::new(f.cols, f.rows);
        terminal.feed(&terminal_diff(None, &f));
        assert_eq!(terminal.snapshot().cells, f.cells);
        let mut router = Router::default();
        assert_eq!(
            actions(router.route(
                click(Point {
                    x: bounds.x + 2,
                    y: status::table_y(bounds, &ws.ui.status)
                }),
                &f
            ))
            .len(),
            1
        );
    }
}

#[test]
fn dev_badge_is_visible_in_grid_horizontal_tabs_and_compact_sidebars() {
    use kelpmux::native::ui::TabPosition;
    for size in [(40, 12), (80, 24), (160, 50)] {
        let position = TabPosition::Left;
        for grid in [false, true] {
            let mut ws = workspace(size, (1, 1));
            ws.ui.config.tab_position = position;
            if !grid {
                ws.apply(&Action::Select(1)).unwrap();
            }
            let plain = frame(&ws);
            ws.ui.show_dev_badge = true;
            ws.ui.vitals = vec![("CPU 100% RAM 51%".into(), 114)];
            let f = frame(&ws);
            if f.sidebar_status() {
                let width = kelpmux::native::workspace::sidebar_width(f.cols) - 1;
                let x = width.saturating_sub(5) / 2;
                let y = (0..f.rows)
                    .find(|y| {
                        f.cells[usize::from(y * f.cols + x)..usize::from(y * f.cols + x + 5)]
                            .iter()
                            .map(|cell| cell.text.as_str())
                            .collect::<String>()
                            == "D E V"
                    })
                    .expect("centered sidebar watermark missing");
                assert!(y < f.rows - kelpmux::native::workspace::sidebar_status_rows(f.rows));
                let cell = &f.cells[usize::from(y * f.cols + x)];
                assert_eq!(cell.bg, Color::Indexed(238));
                assert_eq!(cell.fg, Color::Indexed(203));
                assert!(cell.bold);
                assert_eq!(plain.controls(), f.controls());
                assert_eq!(plain.panes, f.panes);
                continue;
            }
            let badge_cols = kelpmux::native::ui::GRID_DEV_COLS;
            let start = usize::from((f.rows - 1) * f.cols + f.footer_cols() - badge_cols);
            let cells: Vec<_> = f
                .cells
                .iter()
                .enumerate()
                .skip(start)
                .take(usize::from(badge_cols))
                .collect();
            assert_eq!(cells.len(), usize::from(badge_cols));
            assert_eq!(
                cells
                    .iter()
                    .map(|(_, cell)| cell.text.as_str())
                    .collect::<String>(),
                " D E V "
            );
            assert!(cells.iter().all(|(_, cell)| cell.bold
                && cell.fg == Color::Indexed(203)
                && cell.bg == Color::Rgb(98, 42, 48)));
            let sidebar = f.sidebar_status();
            assert!(cells.iter().all(|(i, _)| {
                let x = *i as u16 % f.cols;
                let y = *i as u16 / f.cols;
                if sidebar {
                    x < kelpmux::native::workspace::sidebar_width(f.cols) - 1
                } else {
                    y == f.rows - 1 && x >= f.footer_cols() - badge_cols
                }
            }));
            assert_eq!(plain.controls(), f.controls());
            assert_eq!(plain.panes, f.panes);
        }
    }
}
#[test]
fn grid_footer_help_fills_its_hit_area_and_agents_keeps_right_padding() {
    let ws = workspace((120, 40), (2, 2));
    let f = frame(&ws);
    let help = f.controls()[3];
    let background = f.cells[usize::from(help.y * f.cols + help.x)].bg;
    assert!(
        (help.x..help.x + help.cols)
            .all(|x| f.cells[usize::from(help.y * f.cols + x)].bg == background)
    );
    let agents = f.history_controls()[1];
    let label: String = (agents.x..agents.x + agents.cols)
        .map(|x| f.cells[usize::from(agents.y * f.cols + x)].text.as_str())
        .collect();
    assert_eq!(label, " ◇ Agents ");
}

#[test]
fn sidebar_disks_keep_only_pies_and_percentages_on_one_clickable_line() {
    use kelpmux::native::{
        status::{self, Sort},
        ui::TabPosition,
        vitals::{Vitals, render_segments},
    };
    for size in [(40, 18), (80, 24), (120, 40), (160, 40), (240, 70)] {
        let mut ws = workspace(size, (1, 1));
        ws.ui.config.tab_position = TabPosition::Left;
        if size.0 == 120 {
            ws.ui.config.sidebar_columns = Some(27);
        }
        ws.apply(&Action::Select(1)).unwrap();
        ws.ui.vitals = render_segments(&Vitals {
            cpu: Some(51),
            memory: Some(45),
            swap: Some(0),
            disks: vec![20, 95],
            ..Default::default()
        });
        ws.ui.disk_readings = vec![("/".into(), 20), ("/data".into(), 95)];
        let f = frame(&ws);
        let top = f.rows - kelpmux::native::workspace::sidebar_status_rows(f.rows);
        let width = f.sidebar_width() - 1;
        let y = top + 4;
        let row = &f.cells[usize::from(y * f.cols)..usize::from(y * f.cols + width)];
        let text = row
            .iter()
            .map(|cell| cell.text.as_str())
            .collect::<String>();
        assert!(!text.contains('/'), "{text}");
        assert!(!text.contains("data"), "{text}");
        assert!(text.contains("20%") && text.contains("95%"), "{text}");
        assert!(text.contains("◔ 20%") && text.contains("● 95%"), "{text}");
        assert!(
            !row.iter()
                .any(|cell| matches!(cell.text.as_str(), "▰" | "▱"))
        );
        for (pie, color) in [("◔", 222), ("●", 196)] {
            assert!(
                row.iter()
                    .any(|cell| cell.text == pie && cell.fg == Color::Indexed(color))
            );
        }
        for x in 0..width {
            assert_eq!(status::metric_target(&f, Point { x, y }), Some(Sort::Read));
        }
        ws.ui.disk_readings = vec![("/".into(), 100), ("/data".into(), 100)];
        let f = frame(&ws);
        let text = f.cells[usize::from(y * f.cols)..usize::from(y * f.cols + width)]
            .iter()
            .map(|cell| cell.text.as_str())
            .collect::<String>();
        assert!(
            !text.contains('/') && text.matches("100%").count() == 2,
            "{text}"
        );
    }
}

#[test]
fn status_task_counts_yield_to_long_searches_and_narrow_windows() {
    use kelpmux::native::status::{self, Snapshot, Sort};
    for size in [(40, 24), (80, 30), (160, 40)] {
        for query in [String::new(), "worker".into(), "x".repeat(160)] {
            let mut ws = workspace(size, (1, 1));
            ws.apply(&Action::StatusOpen(Sort::Cpu)).unwrap();
            ws.ui.status = Snapshot {
                ready: true,
                tasks: 123,
                running: 4,
                ..Default::default()
            };
            ws.ui.status_query = query.clone();
            let f = frame(&ws);
            let bounds = status::bounds(f.cols, f.rows);
            let y = bounds.y + 1 + status::summary_height(bounds, &ws.ui.status);
            let text = f.cells[usize::from(y * f.cols + bounds.x + 18)
                ..usize::from(y * f.cols + bounds.x + bounds.cols - 1)]
                .iter()
                .map(|cell| cell.text.as_str())
                .collect::<String>();
            if size.0 >= 80 && query.len() < 160 {
                assert!(text.ends_with("Tasks 123 (4 running)"));
            } else {
                assert!(!text.contains("Tasks"));
            }
            if !query.is_empty() {
                assert!(text.starts_with("Search: "));
            }
        }
    }
}

#[test]
fn sidebar_horizontal_bars_and_footer_tracks_preserve_values_colors_and_disk_pies() {
    use kelpmux::native::{
        ui::TabPosition,
        vitals::{Vitals, render_segments},
    };
    for dev in [false, true] {
        let position = TabPosition::Left;
        for grid in [false, true] {
            for theme in [None, Some([16, 16, 16]), Some([240, 240, 240])] {
                let mut ws = workspace((160, 40), (1, 1));
                ws.ui.config.tab_position = position;
                ws.ui.show_dev_badge = dev;
                ws.ui.terminal_theme[1] = theme;
                if !grid {
                    ws.apply(&Action::Select(1)).unwrap();
                }
                ws.ui.vitals = render_segments(&Vitals {
                    cpu: Some(0),
                    memory: Some(51),
                    swap: Some(100),
                    disks: vec![51],
                    ..Default::default()
                });
                let f = frame(&ws);
                let bars: Vec<_> = f
                    .cells
                    .iter()
                    .filter(|cell| matches!(cell.text.as_str(), "▁" | "▄" | "█"))
                    .collect();
                if f.sidebar_status() {
                    assert!(bars.is_empty());
                    let width = kelpmux::native::workspace::sidebar_width(f.cols) - 1;
                    let top = f.rows - kelpmux::native::workspace::sidebar_status_rows(f.rows);
                    let length = width - 16;
                    for (index, (percent, color)) in
                        [(0u16, 114), (51, 141), (100, 73)].into_iter().enumerate()
                    {
                        let start = usize::from((top + 1 + index as u16) * f.cols);
                        let filled = (percent * length + 50) / 100;
                        for offset in 0..length {
                            let cell = &f.cells[start + usize::from(10 + offset)];
                            assert_eq!(cell.text, if offset < filled { "▰" } else { "▱" });
                            if offset < filled {
                                assert_eq!(cell.fg, Color::Indexed(color));
                            }
                            assert_ne!(cell.fg, cell.bg);
                        }
                        assert_eq!(
                            f.cells[start + usize::from(width - 5)..start + usize::from(width - 1)]
                                .iter()
                                .map(|cell| cell.text.as_str())
                                .collect::<String>(),
                            format!("{percent:>3}%")
                        );
                    }
                } else {
                    assert_eq!(bars.len(), 3);
                    for bar in bars {
                        assert_eq!(bar.bg, Color::Indexed(244));
                        assert_ne!(bar.fg, bar.bg);
                    }
                }
                if !f.sidebar_status() {
                    let pie = f.cells.iter().find(|cell| cell.text == "◑").unwrap();
                    assert_ne!(pie.bg, Color::Indexed(244));
                }
                let mut terminal = Terminal::new(f.cols, f.rows);
                terminal.feed(&terminal_diff(None, &f));
                assert_eq!(terminal.snapshot().cells, f.cells);
            }
        }
    }
}

#[test]
fn crowded_compact_sidebar_keeps_dev_watermark_between_metric_labels_and_values() {
    use kelpmux::native::{
        ui::TabPosition,
        vitals::{Vitals, render_segments},
    };
    let mut ws = workspace((40, 11), (5, 4));
    ws.ui.config.tab_position = TabPosition::Left;
    ws.ui.show_dev_badge = true;
    ws.ui.vitals = render_segments(&Vitals {
        cpu: Some(51),
        ..Default::default()
    });
    ws.apply(&Action::Select(1)).unwrap();
    let f = frame(&ws);
    let y = f.rows - kelpmux::native::workspace::sidebar_status_rows(f.rows);
    let width = kelpmux::native::workspace::sidebar_width(f.cols) - 1;
    let row = &f.cells[usize::from(y * f.cols)..usize::from(y * f.cols + width)];
    let text = row
        .iter()
        .map(|cell| cell.text.as_str())
        .collect::<String>();
    assert!(text.contains("CPU"));
    assert!(text.contains("DEV"));
    assert!(text.contains("51%"));
    assert_eq!(
        row[5..8]
            .iter()
            .map(|cell| cell.text.as_str())
            .collect::<String>(),
        "DEV"
    );
    assert_eq!(row[9].text, " ");
    assert_eq!(row[10].text, " ");
    assert_eq!(row[11].text, "▰");
    assert_eq!(
        row[usize::from(width - 4)..usize::from(width)]
            .iter()
            .map(|cell| cell.text.as_str())
            .collect::<String>(),
        " 51%"
    );
}

#[test]
fn compact_sampler_metrics_use_horizontal_sidebar_bars() {
    use kelpmux::native::ui::TabPosition;
    let mut ws = workspace((40, 24), (1, 1));
    ws.ui.config.tab_position = TabPosition::Left;
    ws.ui.vitals = vec![("C51".into(), 114), ("M45".into(), 141)];
    ws.apply(&Action::Select(1)).unwrap();
    let f = frame(&ws);
    let top = f.rows - kelpmux::native::workspace::sidebar_status_rows(f.rows);
    let width = kelpmux::native::workspace::sidebar_width(f.cols) - 1;
    for (offset, label, percent) in [(1, "CPU", "51%"), (2, "Memory", "45%")] {
        let start = usize::from((top + offset) * f.cols);
        let row = f.cells[start..start + usize::from(width)]
            .iter()
            .map(|cell| cell.text.as_str())
            .collect::<String>();
        assert!(
            row.contains(label)
                && row.contains(percent)
                && (row.contains('▰') || row.contains('▱')),
            "{row}"
        );
    }
}

#[test]
fn metrics_hover_as_one_block_and_new_tab_highlights_more_subtly() {
    use kelpmux::native::{
        hover,
        status::{self, Sort},
        ui::TabPosition,
        vitals::{Vitals, render_segments},
        workspace::{self, TabTarget},
    };
    let position = TabPosition::Left;
    let mut ws = workspace((120, 40), (1, 1));
    ws.ui.config.tab_position = position;
    ws.apply(&Action::Select(1)).unwrap();
    ws.ui.vitals = render_segments(&Vitals {
        cpu: Some(51),
        memory: Some(45),
        swap: Some(0),
        disks: vec![51],
        ..Default::default()
    });
    let f = frame(&ws);
    let block = status::metric_region(&f).unwrap();
    assert_eq!(hover::strength(&f, block), 8);
    for y in block.y..block.y + block.rows {
        for x in block.x..block.x + block.cols {
            let point = Point { x, y };
            assert_eq!(hover::target(&f, point), Some(block));
            assert!(matches!(
                Router::default().route(click(point), &f).as_slice(),
                [UiMessage::Action(Action::StatusOpen(_))]
            ));
        }
    }
    if f.sidebar_status() {
        assert_eq!(
            status::metric_target(
                &f,
                Point {
                    x: 1,
                    y: block.y + 2
                }
            ),
            Some(Sort::Memory)
        );
    }
    let new = workspace::tab_targets(f.cols, f.rows, &f.ui.config, 1, 0, 0)
        .into_iter()
        .find(|(target, _)| *target == TabTarget::New)
        .unwrap()
        .1;
    assert_eq!(hover::strength(&f, new), 8);
    assert_eq!(hover::strength(&f, f.controls()[0]), 24);
    let mut subtle = Cell {
        bg: Color::Rgb(40, 40, 40),
        ..Default::default()
    };
    let mut normal = subtle.clone();
    hover::highlight(&mut subtle, [None, None], hover::strength(&f, new));
    hover::highlight(&mut normal, [None, None], 24);
    assert_eq!(subtle.bg, Color::Rgb(48, 48, 48));
    assert_eq!(normal.bg, Color::Rgb(64, 64, 64));
    let notice = compose(&ws, &BTreeMap::new(), true, Some("Reconnecting"), 0);
    assert!(status::metric_region(&notice).is_none());
}

#[test]
fn hover_targets_follow_click_geometry_and_never_route_passive_motion_to_controls() {
    use kelpmux::native::{
        hover,
        ui::TabPosition,
        workspace::{TabTarget, tab_close, tab_targets},
    };
    let position = TabPosition::Left;
    let mut ws = workspace((120, 40), (2, 2));
    ws.ui.config.tab_position = position;
    ws.apply(&Action::Select(1)).unwrap();
    let f = frame(&ws);
    let mut regions = f.controls().to_vec();
    for (kind, rect) in tab_targets(f.cols, f.rows, &f.ui.config, 4, 0, 0) {
        if matches!(kind, TabTarget::Pane(_)) {
            regions.push(tab_close(rect));
        } else if kind == TabTarget::New {
            regions.push(rect);
        }
    }
    for rect in regions {
        let point = Point {
            x: rect.x + rect.cols / 2,
            y: rect.y + rect.rows / 2,
        };
        let target = hover::target(&f, point).expect("clickable control has no hover target");
        assert!(target.contains(point));
        let mut router = Router::default();
        let idle = InputEvent::Mouse(MouseEvent {
            position: point,
            kind: MouseKind::Move,
            button: 3,
            shift: false,
            alt: false,
            ctrl: false,
        });
        assert!(router.route(idle, &f).is_empty());
        assert!(!router.route(click(point), &f).is_empty());
    }
    let body = f
        .panes
        .iter()
        .find(|view| view.pane.id == f.active)
        .unwrap()
        .body;
    assert!(
        hover::target(
            &f,
            Point {
                x: body.x + 1,
                y: body.y + 1
            }
        )
        .is_none()
    );
    let mut observer = f.clone();
    observer.controller = false;
    assert!(
        hover::target(
            &observer,
            Point {
                x: f.controls()[0].x,
                y: f.controls()[0].y
            }
        )
        .is_none()
    );
}

#[test]
fn passive_motion_preserves_dialog_selection_and_requires_application_all_motion_mode() {
    use kelpmux::native::{hover, ui::DialogKind};
    let mut ws = workspace((120, 40), (1, 1));
    ws.apply(&Action::Config).unwrap();
    let f = frame(&ws);
    let bounds = kelpmux::native::workspace::dialog_bounds_for(f.cols, f.rows, DialogKind::Config);
    let control = kelpmux::native::workspace::config_targets(bounds)[0].2;
    let point = Point {
        x: control.x,
        y: control.y,
    };
    assert!(hover::target(&f, point).is_some());
    let motion = |point| {
        InputEvent::Mouse(MouseEvent {
            position: point,
            kind: MouseKind::Move,
            button: 3,
            shift: false,
            alt: false,
            ctrl: false,
        })
    };
    assert!(Router::default().route(motion(point), &f).is_empty());
    ws.apply(&Action::DialogClose).unwrap();
    let mut f = frame(&ws);
    let point = Point {
        x: f.panes[0].body.x + 2,
        y: f.panes[0].body.y + 2,
    };
    f.panes[0].modes.mouse_click = true;
    assert!(Router::default().route(motion(point), &f).is_empty());
    f.panes[0].modes.mouse_motion = true;
    assert!(matches!(
        Router::default().route(motion(point), &f).as_slice(),
        [UiMessage::Mouse(_)]
    ));
}

#[test]
fn modal_hover_only_highlights_visible_dialog_buttons() {
    use kelpmux::native::{hover, ui::DialogKind};
    let mut ws = workspace((120, 40), (1, 1));
    ws.apply(&Action::ClosePaneRequest(1)).unwrap();
    let f = frame(&ws);
    let bounds =
        kelpmux::native::workspace::dialog_bounds_for(f.cols, f.rows, DialogKind::CloseConfirm);
    for button in kelpmux::native::workspace::close_buttons(bounds) {
        let point = Point {
            x: button.x + 1,
            y: button.y + 1,
        };
        assert_eq!(hover::target(&f, point), Some(button));
    }
    let config = f.controls()[0];
    assert!(
        hover::target(
            &f,
            Point {
                x: config.x + 1,
                y: config.y
            }
        )
        .is_none()
    );
}

#[test]
fn conversation_picker_blocks_loading_clicks_and_routes_shared_dialog_geometry() {
    use kelpmux::{
        discovery::polling::Session,
        native::{hover, ui::DialogKind, workspace::dialog_bounds_for},
    };
    let mut ws = workspace((120, 40), (1, 1));
    ws.panes[0].kind = Some(Kind::Codex);
    ws.apply(&Action::AgentLinkPicker(1)).unwrap();
    let f = frame(&ws);
    assert!(
        Router::default()
            .route(InputEvent::Bytes(b"\r".to_vec()), &f)
            .is_empty()
    );
    ws.ui.agent_link_loading = false;
    ws.ui.agent_sessions = vec![Session {
        kind: Kind::Codex,
        id: "alpha".into(),
        name: "Running conversation".into(),
        status: Status::Working,
    }];
    let f = frame(&ws);
    let bounds = dialog_bounds_for(f.cols, f.rows, DialogKind::AgentLink);
    let point = Point {
        x: bounds.x + 2,
        y: bounds.y + 3,
    };
    assert!(hover::target(&f, point).is_some());
    assert_eq!(
        actions(Router::default().route(click(point), &f)),
        vec![Action::AgentLinkChoose(1)]
    );
    assert_eq!(
        actions(Router::default().route(InputEvent::Bytes(b"\r".to_vec()), &f)),
        vec![Action::AgentLinkChoose(0)]
    );
    let mut observer = f;
    observer.controller = false;
    assert!(Router::default().route(click(point), &observer).is_empty());
    ws.apply(&Action::Overview).unwrap();
    assert_eq!(
        actions(Router::default().route(InputEvent::Bytes(b"l".to_vec()), &frame(&ws))),
        vec![Action::AgentLinkPicker(1)]
    );
}

#[test]
fn old_alerts_are_labeled_historical_and_cannot_jump_to_reused_pane_ids() {
    use kelpmux::native::{ui::DialogKind, workspace::dialog_bounds_for};
    let mut ws = workspace((120, 40), (1, 1));
    ws.panes[0].number = 7;
    ws.panes[0].pid = 100;
    ws.ui.notifications = vec![Notification {
        bell: false,
        id: 1,
        pane: 1,
        title: "Bell · previous conversation".into(),
        status: Status::Unknown,
        at: 1,
        read: false,
        workspace: "preprod".into(),
        origin: Some(NotificationOrigin {
            run: "previous-run".into(),
            pid: 100,
        }),
    }];
    ws.apply(&Action::Notifications).unwrap();
    ws.apply(&Action::NotificationHistory).unwrap();
    let f = frame(&ws);
    let text = f
        .cells
        .iter()
        .map(|cell| cell.text.as_str())
        .collect::<String>();
    assert!(text.contains("historical · former pane 1"));
    let bounds = dialog_bounds_for(f.cols, f.rows, DialogKind::Notifications);
    let point = Point {
        x: bounds.x + 2,
        y: bounds.y + 2,
    };
    assert_eq!(
        actions(Router::default().route(click(point), &f)),
        vec![Action::Acknowledge(1), Action::DialogClose]
    );
    ws.ui.notifications[0].origin.as_mut().unwrap().run = ws.ui.notification_run.clone();
    let f = frame(&ws);
    let text = f
        .cells
        .iter()
        .map(|cell| cell.text.as_str())
        .collect::<String>();
    assert!(text.contains("tab 7"));
    assert!(actions(Router::default().route(click(point), &f)).contains(&Action::Focus(1)));
    ws.panes[0].pid = 200;
    ws.apply(&Action::Focus(1)).unwrap();
    assert!(
        !ws.ui.notifications[0].read,
        "selecting a new shell must not acknowledge another shell's alert"
    );
    ws.ui.notifications[0].origin = None;
    ws.apply(&Action::Notifications).unwrap();
    ws.apply(&Action::NotificationHistory).unwrap();
    assert_eq!(
        actions(Router::default().route(click(point), &frame(&ws))),
        vec![Action::Acknowledge(1), Action::DialogClose]
    );
}

#[test]
fn sidebar_drag_owns_mouse_gesture_and_resizes_all_shared_hit_targets() {
    use kelpmux::native::{hover, ui::DialogKind};
    let mut ws = workspace((120, 40), (2, 1));
    ws.apply(&Action::Read(1)).unwrap();
    let mut router = Router::default();
    let f = frame(&ws);
    let divider = Point {
        x: f.sidebar_width() - 1,
        y: 15,
    };
    assert_eq!(hover::target(&f, divider).unwrap().cols, 1);
    for action in actions(router.route(click(divider), &f)) {
        ws.apply(&action).unwrap();
    }
    for kind in [MouseKind::Move, MouseKind::Release] {
        let f = frame(&ws);
        let event = InputEvent::Mouse(MouseEvent {
            position: Point { x: 44, y: 20 },
            kind,
            button: 0,
            shift: false,
            alt: false,
            ctrl: false,
        });
        let routed = actions(router.route(event, &f));
        assert_eq!(routed, vec![Action::ResizeSidebar(45)]);
        for action in routed {
            ws.apply(&action).unwrap();
        }
    }
    let f = frame(&ws);
    assert_eq!(f.panes[0].body.x, 45);
    assert_eq!(f.panes[0].body.cols, 75);
    assert_eq!(f.controls()[0].cols + f.controls()[1].cols, 44);
    let stored = serde_json::to_string(&ws.ui.config).unwrap();
    ws.ui.config = serde_json::from_str(&stored).unwrap();
    ws.resize(40, 20).unwrap();
    assert_eq!(frame(&ws).panes[0].body.x, 22);
    ws.resize(120, 40).unwrap();
    assert_eq!(frame(&ws).panes[0].body.x, 45);
    let mut observer = frame(&ws);
    observer.controller = false;
    assert!(
        Router::default()
            .route(click(Point { x: 44, y: 15 }), &observer)
            .is_empty()
    );
    ws.apply(&Action::Notifications).unwrap();
    assert_eq!(ws.ui.dialog.unwrap().kind, DialogKind::Notifications);
    assert!(
        !actions(Router::default().route(click(Point { x: 44, y: 15 }), &frame(&ws)))
            .iter()
            .any(|action| matches!(action, Action::ResizeSidebar(_)))
    );
}

#[test]
fn alerts_default_to_unread_history_toggle_and_bulk_acknowledgement_share_mouse_and_keys() {
    use kelpmux::native::ui::{self, DialogKind};
    let mut ws = workspace((120, 40), (2, 1));
    ws.apply(&Action::Read(1)).unwrap();
    ws.ui.notifications = (1..=3)
        .map(|id| Notification {
            bell: false,
            id,
            pane: 2,
            title: format!("event {id}"),
            status: Status::InputNeeded,
            at: id,
            read: id == 1,
            workspace: "test".into(),
            origin: Some(NotificationOrigin {
                run: if id == 3 { "previous-run" } else { "test-run" }.into(),
                pid: 0,
            }),
        })
        .collect();
    ws.apply(&Action::Notifications).unwrap();
    assert_eq!(ws.dialog_entries(), vec![2]);
    let f = frame(&ws);
    let bounds =
        kelpmux::native::workspace::dialog_bounds_for(f.cols, f.rows, DialogKind::Notifications);
    let controls = ui::notification_buttons(bounds);
    for (index, expected) in [
        (0, Action::NotificationHistory),
        (1, Action::AcknowledgeAll),
    ] {
        assert_eq!(
            actions(Router::default().route(
                click(Point {
                    x: controls[index].x,
                    y: controls[index].y
                }),
                &f
            )),
            vec![expected]
        );
    }
    let history = actions(Router::default().route(InputEvent::Bytes(b"h".to_vec()), &f));
    assert_eq!(history, vec![Action::NotificationHistory]);
    ws.apply(&history[0]).unwrap();
    assert_eq!(ws.dialog_entries(), vec![3, 2, 1]);
    ws.apply(&Action::Notifications).unwrap();
    assert_eq!(ws.dialog_entries(), vec![2]);
    let ack = actions(Router::default().route(InputEvent::Bytes(b"a".to_vec()), &frame(&ws)));
    assert_eq!(ack, vec![Action::AcknowledgeAll]);
    ws.apply(&ack[0]).unwrap();
    assert!(ws.dialog_entries().is_empty());
    assert!(ws.ui.notifications.iter().all(|item| item.read));
    assert_eq!(ws.ui.notifications.len(), 3);
    let text: String = frame(&ws)
        .cells
        .iter()
        .map(|cell| cell.text.as_str())
        .collect();
    assert!(text.contains("No unread alerts"));
    ws.apply(&Action::NotificationHistory).unwrap();
    assert_eq!(ws.dialog_entries(), vec![3, 2, 1]);
    ws.ui.notifications[2].read = false;
    assert!(!ui::has_unread_notifications(&ws.ui, &ws.panes));
    ws.ui.notifications[2].origin = Some(NotificationOrigin {
        run: "test-run".into(),
        pid: 999,
    });
    ws.ui.notification_history = false;
    assert!(
        ws.dialog_entries().is_empty(),
        "a replaced shell's alert belongs in history"
    );
    assert!(!ui::has_unread_notifications(&ws.ui, &ws.panes));
}

#[test]
fn incomplete_grids_keep_columns_and_show_noninteractive_inactive_slots() {
    use kelpmux::native::hover;
    for size in [(120, 40), (120, 80), (240, 70)] {
        for background in [None, Some([12, 18, 24]), Some([246, 244, 240])] {
            let mut ws = workspace(size, (3, 2));
            ws.panes.pop();
            ws.ui.terminal_theme[1] = background;
            ws.reflow();
            let slots = ws.grid_slots();
            assert_eq!(slots.len(), 6);
            let f = frame(&ws);
            assert_eq!(f.panes.len(), 5);
            for (view, slot) in f.panes.iter().zip(&slots) {
                assert_eq!(view.rect, *slot);
            }
            let cols = usize::from(ws.automatic_shape().0);
            for index in cols..slots.len() {
                assert_eq!(slots[index].x, slots[index % cols].x);
                assert_eq!(slots[index].cols, slots[index % cols].cols);
            }
            let empty = slots[5];
            let point = Point {
                x: empty.x + empty.cols / 2,
                y: empty.y + empty.rows / 2,
            };
            let row: String = f.cells[usize::from(point.y * f.cols + empty.x)
                ..usize::from(point.y * f.cols + empty.x + empty.cols)]
                .iter()
                .map(|cell| cell.text.as_str())
                .collect();
            assert!(row.contains("Inactive"));
            assert_ne!(
                f.cells[usize::from(point.y * f.cols + point.x)].bg,
                Color::Default
            );
            assert!(Router::default().route(click(point), &f).is_empty());
            assert!(hover::target(&f, point).is_none());
            let mut display = Terminal::new(f.cols, f.rows);
            display.feed(&terminal_diff(None, &f));
            assert_eq!(display.snapshot().cells, f.cells);
        }
    }
}

#[test]
fn double_click_grid_headers_open_regular_tabs_and_sidebar_tabs_only_focus() {
    use kelpmux::native::workspace::{TabTarget, tab_targets};
    for tabs in [false, true] {
        let mut ws = workspace((120, 40), (2, 2));
        if tabs {
            ws.apply(&Action::Select(1)).unwrap();
        }
        let mut router = Router::default();
        let point = if tabs {
            let rect = tab_targets(ws.cols, ws.rows, &ws.ui.config, 4, 0, 0)
                .into_iter()
                .find(|(kind, _)| *kind == TabTarget::Pane(1))
                .unwrap()
                .1;
            Point {
                x: rect.x + 8,
                y: rect.y + 1,
            }
        } else {
            let rect = ws.layout()[1].rect;
            Point {
                x: rect.x + 8,
                y: rect.y,
            }
        };
        for (index, expected) in [
            Action::Focus(2),
            if tabs {
                Action::Focus(2)
            } else {
                Action::Read(2)
            },
        ]
        .into_iter()
        .enumerate()
        {
            let routed = actions(router.route(click(point), &frame(&ws)));
            assert_eq!(routed, vec![expected]);
            for action in routed {
                ws.apply(&action).unwrap();
            }
            let mut release = match click(point) {
                InputEvent::Mouse(mouse) => mouse,
                _ => unreachable!(),
            };
            release.kind = MouseKind::Release;
            assert!(
                router
                    .route(InputEvent::Mouse(release), &frame(&ws))
                    .is_empty()
            );
            if index == 0 {
                assert!(!matches!(ws.reading, ReadingMode::Fullscreen(_)));
            }
        }
        let zoomed = frame(&ws);
        assert_eq!(zoomed.reading, ReadingMode::Tabs(2));
        assert!(zoomed.sidebar_status());
        let mut regular = workspace((120, 40), (2, 2));
        regular.apply(&Action::Select(2)).unwrap();
        assert_eq!(ws.layout(), regular.layout());
        assert!(ws.ui.zoom_return.is_none());
        assert_eq!(ws.panes.len(), 4);
    }
}

#[test]
fn dragging_headers_does_not_arm_double_click_zoom() {
    let ws = workspace((120, 40), (2, 1));
    let f = frame(&ws);
    let mut router = Router::default();
    let start = Point { x: 8, y: 0 };
    assert_eq!(
        actions(router.route(click(start), &f)),
        vec![Action::Focus(1)]
    );
    for kind in [MouseKind::Move, MouseKind::Release] {
        assert!(
            router
                .route(
                    InputEvent::Mouse(MouseEvent {
                        position: Point { x: 20, y: 0 },
                        kind,
                        button: 0,
                        shift: false,
                        alt: false,
                        ctrl: false
                    }),
                    &f
                )
                .is_empty()
        );
    }
    assert_eq!(
        actions(router.route(click(start), &f)),
        vec![Action::Focus(1)]
    );
}

#[test]
fn changing_views_between_header_clicks_does_not_trigger_zoom() {
    let mut ws = workspace((120, 40), (2, 1));
    let mut router = Router::default();
    let header = Point { x: 8, y: 0 };
    let routed = actions(router.route(click(header), &frame(&ws)));
    for action in routed {
        ws.apply(&action).unwrap();
    }
    let release = InputEvent::Mouse(MouseEvent {
        position: header,
        kind: MouseKind::Release,
        button: 0,
        shift: false,
        alt: false,
        ctrl: false,
    });
    assert!(router.route(release, &frame(&ws)).is_empty());
    let mode = frame(&ws).controls()[1];
    let routed = actions(router.route(
        click(Point {
            x: mode.x,
            y: mode.y,
        }),
        &frame(&ws),
    ));
    assert_eq!(routed, vec![Action::Read(1)]);
    for action in routed {
        ws.apply(&action).unwrap();
    }
    assert_eq!(
        actions(router.route(click(Point { x: 8, y: 1 }), &frame(&ws))),
        vec![Action::Focus(1)]
    );
}

#[test]
fn minimum_sidebar_width_preserves_five_load_sections_and_legacy_saved_widths() {
    use kelpmux::native::{
        ui::MIN_SIDEBAR_COLUMNS,
        vitals::{Vitals, render_segments},
    };
    for cols in [40, 80, 120, 240] {
        for dev in [false, true] {
            let mut ws = workspace((cols, 40), (2, 2));
            ws.apply(&Action::Select(1)).unwrap();
            ws.apply(&Action::ResizeSidebar(MIN_SIDEBAR_COLUMNS - 1))
                .unwrap();
            assert_eq!(ws.ui.config.sidebar_columns, Some(MIN_SIDEBAR_COLUMNS));
            ws.ui.show_dev_badge = dev;
            ws.ui.vitals = render_segments(&Vitals {
                cpu: Some(51),
                memory: Some(100),
                swap: Some(0),
                ..Default::default()
            });
            // Previously saved narrower sidebars remain valid, but render at the new minimum.
            ws.ui.config.sidebar_columns = Some(18);
            ws.ui.config.validate().unwrap();
            let f = frame(&ws);
            assert_eq!(f.sidebar_width(), MIN_SIDEBAR_COLUMNS);
            let sidebar_rows: Vec<_> = f
                .cells
                .chunks(usize::from(f.cols))
                .map(|row| &row[..usize::from(f.sidebar_width() - 1)])
                .collect();
            for labels in [&["CPU"][..], &["Memory", "RAM"][..], &["Swap", "SWP"][..]] {
                let row = sidebar_rows
                    .iter()
                    .find(|row| {
                        let text: String = row.iter().map(|c| c.text.as_str()).collect();
                        labels
                            .iter()
                            .any(|label| text.trim_start().starts_with(label))
                    })
                    .unwrap();
                assert_eq!(
                    row.iter()
                        .filter(|c| matches!(c.text.as_str(), "▰" | "▱"))
                        .count(),
                    5
                );
                assert_eq!(row.iter().filter(|c| c.text == "%").count(), 1);
            }
        }
    }
}

#[test]
fn status_tabs_have_filled_connected_headers_and_precise_hover_and_click_targets() {
    use kelpmux::native::{
        hover,
        status::{self, Sort, View},
    };
    let mut ws = workspace((120, 40), (1, 1));
    ws.apply(&Action::StatusOpen(Sort::Cpu)).unwrap();
    for selected in [View::Main, View::Io] {
        ws.apply(&Action::StatusView(selected)).unwrap();
        let f = frame(&ws);
        let bounds = status::bounds(f.cols, f.rows);
        for (view, rect) in status::view_tabs(bounds, &ws.ui.status) {
            assert_eq!(status::table_y(bounds, &ws.ui.status), rect.y + 1);
            for x in rect.x..rect.x + rect.cols {
                let cell = &f.cells[usize::from(rect.y * f.cols + x)];
                assert_eq!(
                    cell.bg,
                    Color::Indexed(if selected == view { 114 } else { 67 })
                );
                assert!(!matches!(cell.text.as_str(), "[" | "]"));
                let point = Point { x, y: rect.y };
                assert_eq!(hover::target(&f, point), Some(rect));
                assert_eq!(
                    actions(Router::default().route(click(point), &f)),
                    vec![Action::StatusView(view)]
                );
            }
        }
        let point = Point {
            x: bounds.x + bounds.cols - 4,
            y: bounds.y + 1 + status::summary_height(bounds, &ws.ui.status),
        };
        assert!(Router::default().route(click(point), &f).is_empty());
        let mut terminal = Terminal::new(f.cols, f.rows);
        terminal.feed(&terminal_diff(None, &f));
        assert_eq!(terminal.snapshot().cells, f.cells);
    }
}

#[test]
fn input_requests_use_a_graphical_attention_symbol_in_tabs_grid_parked_and_overview() {
    for tabs in [false, true] {
        let mut ws = workspace((120, 40), (2, 1));
        ws.panes[0].kind = Some(Kind::Codex);
        ws.panes[0].status = Status::InputNeeded;
        if tabs {
            ws.apply(&Action::Select(1)).unwrap();
        }
        let f = frame(&ws);
        assert!(
            f.cells
                .iter()
                .any(|c| c.text == kelpmux::native::ui::WAIT_ICON && c.fg == Color::Indexed(110))
        );
        assert_eq!(
            kelpmux::native::ui::status_icon(Status::InputNeeded),
            kelpmux::native::ui::WAIT_ICON
        );
        let mut terminal = Terminal::new(f.cols, f.rows);
        terminal.feed(&terminal_diff(None, &f));
        assert_eq!(terminal.snapshot().cells, f.cells);
        ws.apply(&Action::Overview).unwrap();
        let overview = frame(&ws);
        assert!(
            overview
                .cells
                .iter()
                .any(|c| c.text == kelpmux::native::ui::WAIT_ICON)
        );
        ws.apply(&Action::DialogClose).unwrap();
        ws.apply(&Action::Park(1)).unwrap();
        ws.apply(&Action::Parked).unwrap();
        let parked = frame(&ws);
        assert!(
            parked
                .cells
                .iter()
                .any(|c| c.text == kelpmux::native::ui::WAIT_ICON && c.fg == Color::Indexed(110))
        );
    }
}

fn sidebar_tab(ws: &Workspace, wanted: usize) -> Rect {
    use kelpmux::native::workspace::{TabTarget, tab_targets};
    tab_targets(
        ws.cols,
        ws.rows,
        &ws.ui.config,
        ws.panes.len(),
        ws.ui
            .tab_scroll_anchor
            .unwrap_or_else(|| ws.panes.iter().position(|p| p.id == ws.active).unwrap_or(0)),
        0,
    )
    .into_iter()
    .find_map(|(target, rect)| (target == TabTarget::Pane(wanted)).then_some(rect))
    .unwrap()
}
fn drag_event(kind: MouseKind, position: Point) -> InputEvent {
    InputEvent::Mouse(MouseEvent {
        kind,
        position,
        button: 0,
        shift: false,
        alt: false,
        ctrl: false,
    })
}
#[test]
fn sidebar_drag_inserts_without_swapping_and_keeps_active_pane_and_controls() {
    let mut ws = workspace((120, 40), (4, 1));
    ws.apply(&Action::Read(1)).unwrap();
    let mut router = Router::default();
    let source = sidebar_tab(&ws, 0);
    let start = Point {
        x: 5,
        y: source.y + 1,
    };
    for action in actions(router.route(click(start), &frame(&ws))) {
        ws.apply(&action).unwrap();
    }
    let target = sidebar_tab(&ws, 2);
    let drop = Point {
        x: 5,
        y: target.y + target.rows - 1,
    };
    let before_marker = frame(&ws);
    let moved = actions(router.route(drag_event(MouseKind::Move, drop), &frame(&ws)));
    assert_eq!(moved, vec![Action::TabDrag(Some((1, Some(4))))]);
    for action in moved {
        ws.apply(&action).unwrap();
    }
    let marked = frame(&ws);
    assert_eq!(
        ws.panes.iter().map(|p| p.id).collect::<Vec<_>>(),
        [1, 2, 3, 4]
    );
    assert_eq!(marked.panes, before_marker.panes);
    let landing = sidebar_tab(&ws, 2);
    let text = marked.cells[usize::from((landing.y + 1) * marked.cols + landing.x)
        ..usize::from((landing.y + 1) * marked.cols + landing.x + landing.cols)]
        .iter()
        .map(|c| c.text.as_str())
        .collect::<String>();
    assert!(
        text.contains("agent 界 1"),
        "missing source at landing position: {text}"
    );
    assert_ne!(
        marked.cells[usize::from(landing.y * marked.cols + landing.x)].bg,
        before_marker.cells[usize::from(landing.y * marked.cols + landing.x)].bg
    );
    let mut terminal = Terminal::new(marked.cols, marked.rows);
    terminal.feed(&terminal_diff(None, &marked));
    assert_eq!(terminal.snapshot().cells, marked.cells);
    let released = actions(router.route(drag_event(MouseKind::Release, drop), &frame(&ws)));
    assert_eq!(
        released,
        vec![Action::Reorder {
            source: 1,
            before: Some(4)
        }]
    );
    for action in released {
        ws.apply(&action).unwrap();
    }
    assert_eq!(
        ws.panes.iter().map(|p| p.id).collect::<Vec<_>>(),
        [2, 3, 1, 4]
    );
    assert_eq!(ws.active, 1);
    assert!(ws.ui.tab_drop.is_none());
    assert_eq!(
        ws.panes.iter().map(|p| p.number).collect::<Vec<_>>(),
        [1, 2, 3, 4]
    );
    // A drop outside the sidebar is a cancel and cannot reach the application.
    let source = sidebar_tab(&ws, 0);
    router.route(
        click(Point {
            x: 5,
            y: source.y + 1,
        }),
        &frame(&ws),
    );
    let outside = Point { x: 100, y: 10 };
    router.route(drag_event(MouseKind::Move, outside), &frame(&ws));
    assert_eq!(
        actions(router.route(drag_event(MouseKind::Release, outside), &frame(&ws))),
        vec![Action::TabDrag(None)]
    );
}
#[test]
fn held_sidebar_drag_scrolls_at_edges_and_escape_cancels() {
    use std::time::{Duration, Instant};
    let mut ws = workspace((100, 24), (10, 2));
    ws.apply(&Action::Read(1)).unwrap();
    let mut router = Router::default();
    let start = sidebar_tab(&ws, 0);
    router.route(
        click(Point {
            x: 4,
            y: start.y + 1,
        }),
        &frame(&ws),
    );
    let last = (0..20)
        .filter_map(|i| {
            let f = frame(&ws);
            kelpmux::native::workspace::tab_targets(f.cols, f.rows, &f.ui.config, 20, 0, 0)
                .into_iter()
                .find_map(|(t, r)| {
                    (t == kelpmux::native::workspace::TabTarget::Pane(i)).then_some(r)
                })
        })
        .next_back()
        .unwrap();
    router.route(
        drag_event(
            MouseKind::Move,
            Point {
                x: 4,
                y: last.y + last.rows - 1,
            },
        ),
        &frame(&ws),
    );
    let tick = actions(router.tick_at(&frame(&ws), Instant::now() + Duration::from_secs(1)));
    assert!(tick.contains(&Action::ScrollTabs(1)));
    assert_eq!(
        actions(router.route(InputEvent::Bytes(vec![27]), &frame(&ws))),
        vec![Action::TabDrag(None)]
    );
    assert!(router.tick(&frame(&ws)).is_empty());
    // Losing control while holding a tab cancels locally without observer actions.
    router.route(
        click(Point {
            x: 4,
            y: start.y + 1,
        }),
        &frame(&ws),
    );
    let mut observer = frame(&ws);
    observer.controller = false;
    assert!(router.tick(&observer).is_empty());
    assert!(
        router
            .route(
                drag_event(MouseKind::Release, Point { x: 4, y: last.y }),
                &observer
            )
            .is_empty()
    );
}
#[test]
fn config_has_one_blank_row_on_each_side_and_new_tab_only_uses_its_text_row() {
    use kelpmux::native::{
        hover,
        ui::DialogKind,
        workspace::{TabTarget, config_layout, dialog_bounds_for, tab_targets},
    };
    let mut ws = workspace((120, 40), (2, 1));
    ws.apply(&Action::Read(1)).unwrap();
    let f = frame(&ws);
    let new = tab_targets(f.cols, f.rows, &f.ui.config, 2, 0, 0)
        .into_iter()
        .find(|(kind, _)| *kind == TabTarget::New)
        .unwrap()
        .1;
    for y in new.y..new.y + new.rows {
        let p = Point { x: 3, y };
        let routed = actions(Router::default().route(click(p), &f));
        assert_eq!(
            routed,
            if y == new.y + new.rows / 2 {
                vec![Action::NewTab]
            } else {
                vec![]
            }
        );
        assert_eq!(hover::target(&f, p).is_some(), y == new.y + new.rows / 2);
    }
    ws.apply(&Action::Config).unwrap();
    let f = frame(&ws);
    let bounds = dialog_bounds_for(f.cols, f.rows, DialogKind::Config);
    // Above the Notifications block and below its last row (Events).
    for y in [bounds.y + 1, config_layout(bounds).events + 1] {
        let text: String = f.cells[usize::from(y * f.cols + bounds.x + 1)
            ..usize::from(y * f.cols + bounds.x + bounds.cols - 1)]
            .iter()
            .map(|c| c.text.as_str())
            .collect();
        assert!(text.trim().is_empty(), "padding row contained {text:?}");
    }
}

#[test]
fn sidebar_ball_keeps_six_positions_and_padding_despite_legacy_width() {
    for width in [1, 10, 20, 50] {
        let mut ws = workspace((180, 50), (2, 1));
        ws.ui.config.activity_width = width;
        ws.ui.config.validate().unwrap();
        ws.apply(&Action::Read(1)).unwrap();
        ws.panes[0].status = Status::Working;
        let rect = sidebar_tab(&ws, 0);
        let number = kelpmux::native::workspace::tab_number_for(rect, 1);
        let f = frame(&ws);
        let start = usize::from(rect.y * f.cols + number.x + number.cols + 1);
        assert_eq!(f.cells[start - 1].text, " ");
        assert_eq!(
            f.cells[start..start + 6]
                .iter()
                .map(|c| c.text.as_str())
                .collect::<String>(),
            "●·····"
        );
        assert!(f.cells[start..start + 6].iter().all(|c| c.width == 1));
        assert_eq!(f.cells[start + 6].text, " ");
    }
}

#[test]
fn grid_ball_keeps_three_positions_with_one_space_on_either_side() {
    let mut ws = workspace((180, 50), (2, 1));
    ws.panes[0].status = Status::Working;
    let f = frame(&ws);
    let rect = Rect {
        rows: 1,
        ..f.panes[0].rect
    };
    let number = kelpmux::native::workspace::tab_number_for(rect, 1);
    let start = usize::from(rect.y * f.cols + number.x + number.cols + 2);
    assert_eq!(f.cells[start - 1].text, " ");
    assert_eq!(
        f.cells[start..start + 3]
            .iter()
            .map(|c| c.text.as_str())
            .collect::<String>(),
        "●··"
    );
    assert_eq!(f.cells[start + 3].text, " ");
    assert!(
        f.cells[start..start + 3]
            .iter()
            .all(|c| c.width == 1 && c.fg == Color::Rgb(155, 205, 185))
    );
}

#[test]
fn selected_process_header_background_fills_its_entire_column() {
    use kelpmux::native::status::{self, Sort};
    let mut ws = workspace((180, 50), (1, 1));
    for sorted in [Sort::Cpu, Sort::Memory, Sort::Pid] {
        ws.apply(&Action::StatusOpen(sorted)).unwrap();
        let f = frame(&ws);
        let bounds = status::bounds(f.cols, f.rows);
        let y = status::table_y(bounds, &ws.ui.status);
        let mut x = bounds.x + 1;
        for (_, size, sort) in status::columns(bounds.cols - 2, ws.ui.status_view, &ws.ui.status) {
            let available = if size == 0 {
                bounds.x + bounds.cols - 1 - x
            } else {
                size
            };
            for col in x..x + available {
                assert_eq!(
                    f.cells[usize::from(y * f.cols + col)].bg,
                    Color::Indexed(if sort == Some(sorted) { 71 } else { 114 })
                );
            }
            x += available;
        }
        ws.apply(&Action::DialogClose).unwrap();
    }
}

#[test]
fn every_metrics_entry_opens_cpu_descending_even_after_changing_sort() {
    use kelpmux::native::status::{self, Sort, View};
    for tabs in [false, true] {
        let mut ws = workspace((140, 40), (1, 1));
        ws.ui.vitals = vec![
            ("CPU 5%".into(), 114),
            ("Memory 20%".into(), 141),
            ("Disks 40%".into(), 222),
        ];
        if tabs {
            ws.apply(&Action::Read(1)).unwrap();
        }
        let f = frame(&ws);
        let mut count = 0;
        for y in 0..f.rows {
            for x in 0..f.cols {
                let point = Point { x, y };
                if status::metric_target(&f, point).is_none() {
                    continue;
                }
                ws.apply(&Action::StatusOpen(Sort::Cpu)).unwrap();
                ws.apply(&Action::StatusSort(Sort::Cpu)).unwrap();
                assert!(!ws.ui.status_descending);
                ws.apply(&Action::StatusSort(Sort::Memory)).unwrap();
                ws.apply(&Action::DialogClose).unwrap();
                let routed = actions(Router::default().route(click(point), &frame(&ws)));
                assert_eq!(routed, vec![Action::StatusOpen(Sort::Cpu)]);
                for action in routed {
                    ws.apply(&action).unwrap();
                }
                assert_eq!(ws.ui.status_sort, Sort::Cpu);
                assert!(ws.ui.status_descending);
                assert_eq!(ws.ui.status_view, View::Main);
                ws.apply(&Action::DialogClose).unwrap();
                count += 1;
            }
        }
        assert!(count > 0);
    }
}

#[test]
fn grid_header_background_stays_static_while_the_indicator_animates() {
    let mut ws = workspace((180, 40), (2, 1));
    ws.panes[0].status = Status::Working;
    ws.panes[0].title = "Steady 界 title".into();
    ws.panes[1].status = Status::Idle;
    for active in [1, 2] {
        ws.apply(&Action::Focus(active)).unwrap();
        let base = frame(&ws);
        let working = base.panes[0].rect;
        let idle = base.panes[1].rect;
        let expected = if active == 1 {
            Color::Rgb(50, 79, 109)
        } else {
            Color::Rgb(86, 88, 91)
        };
        assert_eq!(
            base.cells[usize::from(working.y * base.cols + working.x)].bg,
            expected
        );
        let mut swept = vec![false; usize::from(working.cols)];
        for tick in 0..28 {
            let f = compose(&ws, &BTreeMap::new(), true, None, tick);
            for x in 0..working.cols {
                let index = usize::from(working.y * f.cols + working.x + x);
                let before = &base.cells[index];
                let after = &f.cells[index];
                assert_eq!(before.fg, after.fg);
                assert_eq!(before.width, after.width);
                if before.text != after.text {
                    assert!(
                        kelpmux::native::ui::SPINNER_FRAMES.contains(&after.text.as_str())
                            || "▁▂▃▄▅▆▇█●·".contains(after.text.as_str())
                    );
                }
                swept[usize::from(x)] |= before.bg != after.bg;
                let Color::Rgb(r, g, b) = after.bg else {
                    panic!("missing header background");
                };
                let Color::Rgb(br, bg, bb) = before.bg else {
                    unreachable!()
                };
                for (value, original) in [(r, br), (g, bg), (b, bb)] {
                    assert!((original..=original + 16).contains(&value));
                }
            }
            for x in idle.x..idle.x + idle.cols {
                let index = usize::from(idle.y * f.cols + x);
                assert_eq!(f.cells[index], base.cells[index]);
            }
            let mut terminal = Terminal::new(f.cols, f.rows);
            terminal.feed(&terminal_diff(None, &f));
            assert_eq!(terminal.snapshot().cells, f.cells);
        }
        assert!(swept.iter().all(|changed| !*changed));
    }
}

#[test]
fn sidebar_handle_folds_on_click_restores_width_and_hides_rail_controls() {
    use kelpmux::native::{
        hover, status,
        workspace::{TabTarget, tab_targets},
    };
    let mut ws = workspace((120, 40), (4, 1));
    ws.apply(&Action::Read(1)).unwrap();
    ws.apply(&Action::ResizeSidebar(45)).unwrap();
    ws.panes[0].status = Status::Working;
    ws.panes[1].status = Status::InputNeeded;
    ws.ui.show_dev_badge = true;
    let mut router = Router::default();
    let handle = Point { x: 44, y: 20 };
    assert!(router.route(click(handle), &frame(&ws)).is_empty());
    let toggle = actions(router.route(drag_event(MouseKind::Release, handle), &frame(&ws)));
    assert_eq!(toggle, vec![Action::ToggleSidebarFold]);
    ws.apply(&toggle[0]).unwrap();
    let f = frame(&ws);
    assert_eq!(f.sidebar_width(), 4);
    assert_eq!(ws.ui.config.sidebar_columns, Some(45));
    let targets = tab_targets(f.cols, f.rows, &f.ui.config, 4, 0, 0);
    for (kind, rect) in targets {
        let point = Point {
            x: rect.cols - 2,
            y: rect.y,
        };
        match kind {
            TabTarget::Pane(index) => {
                assert_eq!(rect.rows, 2);
                assert_eq!(
                    actions(Router::default().route(click(point), &f)),
                    vec![Action::Focus(index as u64 + 1)]
                );
                assert_eq!(hover::target(&f, point), Some(rect));
            }
            TabTarget::New => assert_eq!(
                actions(Router::default().route(click(point), &f)),
                vec![Action::NewTab]
            ),
            _ => (),
        }
    }
    assert!(f.controls().iter().all(|rect| rect.cols == 0));
    assert!(status::metric_region(&f).is_none());
    assert!(
        !tab_targets(f.cols, f.rows, &f.ui.config, 4, 0, 0)
            .iter()
            .any(|(kind, _)| matches!(kind, TabTarget::New | TabTarget::Parked))
    );
    for y in f.rows - 3..f.rows {
        assert!(
            Router::default()
                .route(click(Point { x: 1, y }), &f)
                .is_empty()
        );
    }
    assert_eq!(
        f.cells[usize::from((f.rows - 2) * f.cols)..usize::from((f.rows - 2) * f.cols + 3)]
            .iter()
            .map(|c| c.text.as_str())
            .collect::<String>(),
        "DEV"
    );
    let mut terminal = Terminal::new(f.cols, f.rows);
    terminal.feed(&terminal_diff(None, &f));
    assert_eq!(terminal.snapshot().cells, f.cells);
    assert!(f.cells.iter().any(|c| c.text == "›"));
    assert!(!f.cells.iter().any(|c| c.text == "×"));
    let handle = Point { x: 3, y: 20 };
    router.route(click(handle), &f);
    let toggle = actions(router.route(drag_event(MouseKind::Release, handle), &f));
    ws.apply(&toggle[0]).unwrap();
    assert_eq!(frame(&ws).sidebar_width(), 45);
    let mut observer = frame(&ws);
    observer.controller = false;
    assert!(
        Router::default()
            .route(click(Point { x: 44, y: 20 }), &observer)
            .is_empty()
    );
}

#[test]
fn sidebar_drag_snaps_with_hysteresis_and_never_becomes_a_fold_click() {
    let mut ws = workspace((120, 40), (4, 1));
    ws.apply(&Action::Read(1)).unwrap();
    ws.apply(&Action::ResizeSidebar(45)).unwrap();
    let mut router = Router::default();
    router.route(click(Point { x: 44, y: 20 }), &frame(&ws));
    for (raw, expected) in [(21, 22), (7, 22), (6, 4), (9, 4), (10, 22), (9, 22), (6, 4)] {
        let point = Point { x: raw - 1, y: 20 };
        let routed = actions(router.route(drag_event(MouseKind::Move, point), &frame(&ws)));
        assert_eq!(routed, vec![Action::ResizeSidebar(raw)]);
        ws.apply(&routed[0]).unwrap();
        assert_eq!(frame(&ws).sidebar_width(), expected);
    }
    let released = actions(router.route(
        drag_event(MouseKind::Release, Point { x: 5, y: 20 }),
        &frame(&ws),
    ));
    assert_eq!(released, vec![Action::ResizeSidebar(6)]);
    assert!(ws.ui.config.sidebar_folded);
    router.route(click(Point { x: 3, y: 20 }), &frame(&ws));
    assert!(
        router
            .route(InputEvent::Bytes(vec![27]), &frame(&ws))
            .is_empty()
    );
    assert!(
        router
            .route(
                drag_event(MouseKind::Release, Point { x: 3, y: 20 }),
                &frame(&ws)
            )
            .is_empty()
    );
}

#[test]
fn folded_sidebar_targets_fit_small_screens_and_scroll_without_overlapping_controls() {
    use kelpmux::native::workspace::{TabTarget, sidebar_controls, tab_targets};
    let config = kelpmux::native::ui::UiConfig {
        sidebar_folded: true,
        ..Default::default()
    };
    for rows in [10, 18, 40] {
        for count in [0, 1, 5, 50] {
            let targets = tab_targets(80, rows, &config, count, count.saturating_sub(1), 0);
            let controls = sidebar_controls(80, rows, 0, &config);
            let tabs: Vec<_> = targets
                .iter()
                .filter(|(kind, _)| *kind != TabTarget::Parked)
                .collect();
            for (index, (kind, rect)) in tabs.iter().enumerate() {
                assert_eq!(
                    rect.rows,
                    if matches!(kind, TabTarget::Pane(_)) {
                        2
                    } else {
                        1
                    }
                );
                assert!(rect.y + rect.rows <= rows - 3);
                assert_eq!(rect.cols, 3);
                for (_, other) in tabs.iter().skip(index + 1) {
                    assert!(rect.y + rect.rows <= other.y || other.y + other.rows <= rect.y);
                }
                if let TabTarget::Pane(pane) = kind {
                    assert!(*pane < count);
                }
            }
            for rect in controls {
                assert_eq!(rect.cols, 0);
            }
            assert!(
                !targets
                    .iter()
                    .any(|(kind, _)| matches!(kind, TabTarget::New | TabTarget::Parked))
            );
            if count > usize::from((rows - 3) / 2) {
                assert!(targets.iter().any(|(kind, _)| *kind == TabTarget::Previous));
                assert!(targets.iter().any(|(kind, _)| *kind == TabTarget::Next));
                assert!(
                    targets
                        .iter()
                        .any(|(kind, _)| *kind == TabTarget::Pane(count - 1))
                );
            }
        }
    }
}

#[test]
fn sidebar_card_matches_derived_palette_and_only_the_indicator_animates() {
    let mut ws = workspace((180, 40), (2, 1));
    ws.apply(&Action::Read(1)).unwrap();
    ws.panes[0].status = Status::Working;
    ws.panes[0].title = "Steady 界 title".into();
    let rect = sidebar_tab(&ws, 0);
    let base = frame(&ws);
    assert_eq!(
        base.cells[usize::from(rect.y * base.cols + rect.x)].bg,
        Color::Rgb(50, 79, 109)
    );
    let title = &base.cells[usize::from((rect.y + 1) * base.cols + rect.x + 2)];
    assert_eq!(title.fg, Color::Rgb(220, 221, 221));
    assert!(title.bold);
    let mut swept = vec![false; usize::from(rect.cols * rect.rows)];
    for tick in 0..30 {
        let f = compose(&ws, &BTreeMap::new(), true, None, tick);
        for y in 0..rect.rows {
            for x in 0..rect.cols {
                let index = usize::from((rect.y + y) * f.cols + rect.x + x);
                let before = &base.cells[index];
                let after = &f.cells[index];
                assert_eq!(before.fg, after.fg);
                assert_eq!(before.bold, after.bold);
                if before.text != after.text {
                    assert!(
                        kelpmux::native::ui::SPINNER_FRAMES.contains(&after.text.as_str())
                            || "▁▂▃▄▅▆▇█●·".contains(after.text.as_str())
                    );
                }
                swept[usize::from(y * rect.cols + x)] |= before.bg != after.bg;
            }
        }
        let mut terminal = Terminal::new(f.cols, f.rows);
        terminal.feed(&terminal_diff(None, &f));
        assert_eq!(terminal.snapshot().cells, f.cells);
    }
    assert!(swept.iter().all(|changed| !*changed));
}

#[test]
fn accent_presets_have_shared_click_hover_and_keyboard_targets_on_small_screens() {
    use kelpmux::native::{
        hover,
        ui::{Accent, DialogKind, UiConfig},
        workspace::{accent_targets, dialog_bounds_for},
    };
    assert!(serde_json::from_str::<Accent>("\"#abcdef\"").is_err());
    assert_eq!(
        serde_json::from_str::<UiConfig>("{}").unwrap().accent,
        Accent::Blue
    );
    for size in [(40, 10), (80, 20), (120, 40)] {
        let mut ws = workspace(size, (2, 1));
        ws.apply(&Action::Config).unwrap();
        let bounds = dialog_bounds_for(ws.cols, ws.rows, DialogKind::Config);
        for (index, (accent, rect)) in accent_targets(bounds).into_iter().enumerate() {
            assert_eq!(rect.rows, if size.1 >= 18 { 3 } else { 1 });
            assert!(rect.y > bounds.y && rect.y + rect.rows < bounds.y + bounds.rows);
            assert!(rect.x >= bounds.x && rect.x + rect.cols <= bounds.x + bounds.cols);
            let f = frame(&ws);
            let point = Point {
                x: rect.x,
                y: rect.y,
            };
            assert_eq!(hover::target(&f, point), Some(rect));
            for y in rect.y..rect.y + rect.rows {
                let point = Point { x: rect.x, y };
                assert_eq!(hover::target(&f, point), Some(rect));
                assert!(
                    actions(Router::default().route(click(point), &f))
                        .contains(&Action::AccentSet(accent))
                );
            }
            for action in actions(Router::default().route(click(point), &f)) {
                ws.apply(&action).unwrap();
            }
            assert_eq!(ws.ui.config.accent, accent);
            assert_eq!(
                ws.ui.dialog.unwrap().selection,
                kelpmux::native::workspace::CONFIG_ACCENTS + index
            );
            // Keyboard activation uses the same preset as the clicked card.
            ws.apply(&Action::AccentSet(Accent::Blue)).unwrap();
            for action in
                actions(Router::default().route(InputEvent::Bytes(vec![b'\r']), &frame(&ws)))
            {
                ws.apply(&action).unwrap();
            }
            assert_eq!(ws.ui.config.accent, accent);
            let rendered = frame(&ws);
            assert_eq!(
                rendered.cells[usize::from((rect.y + rect.rows / 2) * rendered.cols + rect.x)].text,
                " "
            );
            assert_eq!(
                rendered.cells[usize::from((rect.y + rect.rows / 2) * rendered.cols + rect.x + 1)]
                    .text,
                "●"
            );
        }
        let mut observer = frame(&ws);
        observer.controller = false;
        let rect = accent_targets(bounds)[1].1;
        assert!(
            Router::default()
                .route(
                    click(Point {
                        x: rect.x,
                        y: rect.y
                    }),
                    &observer
                )
                .is_empty()
        );
    }
}

#[test]
fn neutral_sidebar_surfaces_follow_terminal_background_independently_of_accent() {
    use kelpmux::native::ui::Accent;
    let blend = |base: [u8; 3], tint: [u8; 3], percent: u16| {
        let c: [u8; 3] = std::array::from_fn(|i| {
            ((u16::from(base[i]) * (100 - percent) + u16::from(tint[i]) * percent) / 100) as u8
        });
        Color::Rgb(c[0], c[1], c[2])
    };
    for background in [[5, 5, 5], [17, 28, 48], [39, 33, 30], [243, 239, 231]] {
        let light = background[0] > 128;
        let ink = if light { [0; 3] } else { [255; 3] };
        for accent in Accent::ALL {
            let mut ws = workspace((120, 40), (4, 1));
            ws.apply(&Action::Read(1)).unwrap();
            ws.ui.terminal_theme[1] = Some(background);
            ws.apply(&Action::AccentSet(accent)).unwrap();
            let f = frame(&ws);
            let at = |x: u16, y: u16| &f.cells[usize::from(y * f.cols + x)];
            assert_eq!(at(0, 20).bg, blend(background, ink, 4));
            let odd = sidebar_tab(&ws, 2);
            let even = sidebar_tab(&ws, 1);
            let selected = sidebar_tab(&ws, 0);
            assert_eq!(at(0, odd.y).bg, blend(background, ink, 14));
            assert_eq!(at(0, even.y).bg, blend(background, ink, 5));
            assert_ne!(at(0, odd.y).bg, at(0, even.y).bg);
            assert_eq!(at(0, selected.y).bg, blend(background, accent.rgb(), 34));
            assert_eq!(at(0, selected.y).fg, blend([0; 3], accent.rgb(), 100));
            assert_eq!(at(2, selected.y + 1).fg, blend(background, ink, 85));
            let controls = f.controls();
            assert_eq!(at(controls[0].x, controls[0].y).bg, Color::Rgb(36, 80, 111));
            assert_eq!(at(controls[2].x, controls[2].y).bg, Color::Rgb(81, 72, 95));
            let footer_color = |rect: Rect| {
                let start = usize::from((rect.y + rect.rows / 2) * f.cols + rect.x);
                f.cells[start..start + usize::from(rect.cols)]
                    .iter()
                    .find(|c| c.text != " ")
                    .unwrap()
                    .fg
            };
            assert_eq!(footer_color(f.controls()[0]), Color::Indexed(231));
            assert_eq!(footer_color(f.controls()[1]), Color::Indexed(231));
            assert_ne!(
                at(controls[0].x, controls[0].y).bg,
                at(controls[1].x, controls[1].y).bg
            );
            // Background sheen changes only the card fill, in the right direction for the theme.
            ws.panes[0].status = Status::Working;
            for tick in 0..30 {
                let animated = compose(&ws, &BTreeMap::new(), true, None, tick);
                let Color::Rgb(r, g, b) =
                    animated.cells[usize::from(selected.y * animated.cols)].bg
                else {
                    panic!()
                };
                let Color::Rgb(br, bg, bb) = at(0, selected.y).bg else {
                    panic!()
                };
                for (value, original) in [(r, br), (g, bg), (b, bb)] {
                    if light {
                        assert!(value <= original);
                    } else {
                        assert!(value >= original);
                    }
                }
            }
            ws.apply(&Action::ToggleSidebarFold).unwrap();
            let folded = frame(&ws);
            let second = kelpmux::native::workspace::tab_targets(
                folded.cols,
                folded.rows,
                &folded.ui.config,
                4,
                0,
                0,
            )[1]
            .1;
            assert_eq!(
                folded.cells[usize::from(second.y * folded.cols)].bg,
                blend(background, ink, 5)
            );
            let mut terminal = Terminal::new(folded.cols, folded.rows);
            terminal.feed(&terminal_diff(None, &folded));
            assert_eq!(terminal.snapshot().cells, folded.cells);
        }
    }
}

#[test]
fn typed_notifications_and_statuses_keep_completion_separate_from_attention() {
    use kelpmux::native::ui::{self, ALERT_ICON, DONE_ICON, WAIT_ICON};
    for (status, expected) in [
        (Status::TurnFinished, DONE_ICON),
        (Status::InputNeeded, WAIT_ICON),
        (Status::Failed, ALERT_ICON),
    ] {
        for mode in 0..4 {
            let mut ws = workspace((120, 40), (2, 1));
            ws.panes[0].kind = Some(Kind::Codex);
            ws.panes[0].status = status;
            ws.ui.notifications = vec![
                Notification {
                    bell: false,
                    id: 1,
                    pane: 1,
                    title: "Typed state".into(),
                    status,
                    at: 10,
                    read: false,
                    workspace: "test".into(),
                    origin: Some(NotificationOrigin {
                        run: "test-run".into(),
                        pid: 0,
                    }),
                },
                Notification {
                    bell: false,
                    id: 2,
                    pane: 1,
                    title: "Bell · agent".into(),
                    status: Status::Unknown,
                    at: 11,
                    read: false,
                    workspace: "test".into(),
                    origin: Some(NotificationOrigin {
                        run: "test-run".into(),
                        pid: 0,
                    }),
                },
            ];
            assert_eq!(ui::notification_icon(&ws.ui, &ws.panes), Some(expected));
            assert_eq!(
                ui::notification_symbol(&ws.ui, &ws.ui.notifications[1]),
                expected
            );
            ws.ui.notification_history = true;
            let mut historical = ws.ui.notifications[0].clone();
            historical.id = 3;
            historical.status = Status::Failed;
            historical.origin.as_mut().unwrap().run = "old-run".into();
            ws.ui.notifications.push(historical);
            assert_eq!(ui::notification_icon(&ws.ui, &ws.panes), Some(expected));
            if mode == 1 || mode == 2 {
                ws.apply(&Action::Read(1)).unwrap();
            }
            if mode == 2 {
                ws.apply(&Action::ToggleSidebarFold).unwrap();
            }
            if mode == 3 {
                ws.apply(&Action::Park(1)).unwrap();
                ws.apply(&Action::Parked).unwrap();
            }
            let f = frame(&ws);
            let icon = f.cells.iter().find(|c| c.text == expected).unwrap();
            assert_eq!(icon.width, 1);
            if status == Status::TurnFinished {
                assert!(!f.cells.iter().any(|c| c.text == ALERT_ICON));
            }
            let mut terminal = Terminal::new(f.cols, f.rows);
            terminal.feed(&terminal_diff(None, &f));
            assert_eq!(terminal.snapshot().cells, f.cells);
            // Returning to idle must not turn an unread completion into a warning.
            if status == Status::TurnFinished {
                ws.panes[0].status = Status::Idle;
                for notification in &mut ws.ui.notifications {
                    notification.read = false;
                }
                assert_eq!(ui::pane_indicator(&ws.ui, &ws.panes[0]), Some(DONE_ICON));
            }
        }
    }
}

#[test]
fn grid_drag_previews_landing_without_changing_order_or_terminal_geometry() {
    let mut ws = workspace((120, 40), (2, 2));
    let sizes = ws.terminal_sizes();
    let screens: BTreeMap<_, _> = ws
        .grid_layout()
        .iter()
        .map(|view| {
            let mut term = Terminal::new(view.body.cols, view.body.rows);
            term.feed(&[b'A' + (view.pane.id - 1) as u8]);
            (view.pane.id, term.snapshot())
        })
        .collect();
    let original = compose(&ws, &screens, true, None, 0);
    let source = original.panes.iter().find(|v| v.pane.id == 1).unwrap();
    let target = original.panes.iter().find(|v| v.pane.id == 4).unwrap();
    let start = Point {
        x: source.rect.x + 8,
        y: source.rect.y,
    };
    let destination = Point {
        x: target.rect.x + 8,
        y: target.body.y + 1,
    };
    let mut router = Router::default();
    for action in actions(router.route(click(start), &original)) {
        ws.apply(&action).unwrap();
    }
    let moved = actions(router.route(drag_event(MouseKind::Move, destination), &original));
    assert_eq!(moved, vec![Action::GridDrag(Some((1, 4)))]);
    for action in moved {
        ws.apply(&action).unwrap();
    }
    let preview = compose(&ws, &screens, true, None, 0);
    assert_eq!(
        ws.panes.iter().map(|p| p.id).collect::<Vec<_>>(),
        [1, 2, 3, 4]
    );
    assert_eq!(ws.terminal_sizes(), sizes);
    assert_eq!(preview.panes, original.panes);
    let at = usize::from(target.body.y * preview.cols + target.body.x);
    assert_eq!(preview.cells[at].text, "A");
    let header = usize::from(target.rect.y * preview.cols + target.rect.x);
    assert!(
        preview.cells[header..header + usize::from(target.rect.cols)]
            .iter()
            .map(|cell| cell.text.as_str())
            .collect::<String>()
            .contains("Drop here")
    );
    assert_ne!(preview.cells[at].bg, original.cells[at].bg);
    assert!(
        router
            .route(drag_event(MouseKind::Move, destination), &preview)
            .is_empty(),
        "preview must keep the same hit target under the pointer"
    );
    let cancel = actions(router.route(InputEvent::Bytes(vec![27]), &preview));
    assert_eq!(cancel, vec![Action::GridDrag(None)]);
    for action in cancel {
        ws.apply(&action).unwrap();
    }
    let mut mouse_app = original.clone();
    for view in &mut mouse_app.panes {
        view.modes.mouse_click = true;
    }
    assert!(
        router
            .route(drag_event(MouseKind::Release, destination), &mouse_app)
            .is_empty(),
        "the cancelled drag's release must not reach an application"
    );
    let restored = compose(&ws, &screens, true, None, 0);
    assert!(
        restored.cells == original.cells,
        "cancel must restore the original presentation"
    );
    assert_eq!(screens[&1].cells[0].text, "A");
    let mut terminal = Terminal::new(preview.cols, preview.rows);
    terminal.feed(&terminal_diff(None, &preview));
    assert!(
        terminal.snapshot().cells == preview.cells,
        "drag preview must replay without changing text or styles"
    );
    router.route(click(start), &original);
    router.route(drag_event(MouseKind::Move, destination), &original);
    // Escape can arrive before the server has returned the first preview frame.
    assert_eq!(
        actions(router.route(InputEvent::Bytes(vec![27]), &original)),
        vec![Action::GridDrag(None)]
    );
}

#[test]
fn session_tables_select_rows_and_use_explicit_action_buttons() {
    use kelpmux::native::{
        history::Entry,
        hover,
        ui::DialogKind,
        workspace::{dialog_bounds_for, parked_cards},
    };
    let mut ws = workspace((120, 40), (2, 1));
    for pane in &mut ws.panes {
        pane.kind = Some(Kind::Codex);
        pane.cwd = "/project".into();
    }
    ws.ui.closed_tabs = (0..2)
        .map(|index| Entry {
            key: format!("old:{index}"),
            workspace: "dev".into(),
            pane: index,
            cwd: "/project".into(),
            name: format!("Conversation {index}"),
            kind: Some(Kind::Codex),
            session_id: Some(format!("session-{index}")),
            sessions: vec![],
            argv: vec![],
            closed_at: Some(kelpmux::now()),
            reason: "Closed".into(),
            created_at: None,
        })
        .collect();
    for (action, kind) in [
        (Action::Recovery, DialogKind::Recovery),
        (Action::Agents(AgentFilter::All), DialogKind::Agents),
    ] {
        ws.apply(&action).unwrap();
        let f = frame(&ws);
        let bounds = dialog_bounds_for(f.cols, f.rows, kind);
        for (index, rect) in parked_cards(bounds, 0, 2) {
            for row in 0..rect.rows {
                let point = Point {
                    x: rect.x + 2,
                    y: rect.y + row,
                };
                assert_eq!(hover::target(&f, point), Some(rect));
                let picked = actions(Router::default().route(click(point), &f));
                assert_eq!(picked, vec![Action::DialogPick(index)]);
                let control = kelpmux::native::workspace::session_control(rect);
                assert_eq!(
                    actions(Router::default().route(
                        click(Point {
                            x: control.x,
                            y: rect.y + row
                        }),
                        &f
                    )),
                    if !(1..=2).contains(&row) {
                        vec![Action::DialogPick(index)]
                    } else if kind == DialogKind::Recovery {
                        vec![Action::ReopenRequest(index)]
                    } else {
                        vec![Action::Focus(index as u64 + 1), Action::DialogClose]
                    }
                );
            }
            for y in [rect.y, rect.y + 3] {
                for x in rect.x + 1..rect.x + rect.cols {
                    assert_eq!(f.cells[usize::from(y * f.cols + x)].text, " ");
                }
            }
            let cell = &f.cells[usize::from((rect.y + 3) * f.cols + rect.x + 2)];
            assert!(cell.underline);
            assert_eq!(cell.underline_color, Some(Color::Rgb(99, 126, 144)));
            let mut hovered = cell.clone();
            hover::highlight(&mut hovered, f.ui.terminal_theme, hover::strength(&f, rect));
            assert_eq!(hovered.underline_color, cell.underline_color);
            assert_ne!(hovered.bg, cell.bg);
            assert_eq!(
                cell.bg,
                if index == 0 {
                    Color::Rgb(50, 76, 96)
                } else {
                    Color::Rgb(32, 53, 68)
                }
            );
        }
        let text = f.cells.iter().map(|c| c.text.as_str()).collect::<String>();
        assert!(text.contains("Conversation") && text.contains("/project"));
    }
    assert_eq!(kelpmux::native::ui::activity_phase(3, 3), 0);
    assert_eq!(kelpmux::native::ui::activity_phase(3, 6), 1);
    assert_eq!(kelpmux::native::ui::activity_phase(4, 3), 1);
}

#[test]
fn closed_restore_popup_offers_only_relevant_actions_and_cancel_preserves_history() {
    use kelpmux::native::{
        history::Entry,
        hover,
        ui::DialogKind,
        workspace::{dialog_bounds_for, reopen_buttons},
    };
    for (kind, session_id, argv, labels, expected) in [
        (
            Some(Kind::Codex),
            Some("session-safe"),
            vec![],
            vec!["Resume conversation", "Cancel"],
            vec![Action::ReopenTab(0), Action::DialogClose],
        ),
        (
            Some(Kind::Claude),
            None,
            vec![],
            vec!["Open conversation picker", "Cancel"],
            vec![Action::ReopenTab(0), Action::DialogClose],
        ),
        (
            None,
            None,
            vec!["sleep".to_string(), "60".to_string()],
            vec!["Restart program", "Open folder", "Cancel"],
            vec![
                Action::RerunTab(0),
                Action::ReopenTab(0),
                Action::DialogClose,
            ],
        ),
        (
            None,
            None,
            vec![],
            vec!["Open folder", "Cancel"],
            vec![Action::ReopenTab(0), Action::DialogClose],
        ),
    ] {
        for size in [(40, 10), (120, 40)] {
            let mut ws = workspace(size, (1, 1));
            ws.ui.closed_tabs.push(Entry {
                key: "closed:1".into(),
                workspace: "dev".into(),
                pane: 1,
                name: "My conversation".into(),
                cwd: "/project".into(),
                kind,
                session_id: session_id.map(str::to_owned),
                sessions: vec![],
                argv: argv.clone(),
                closed_at: Some(kelpmux::now()),
                reason: "Closed".into(),
                created_at: None,
            });
            ws.apply(&Action::Recovery).unwrap();
            let list = frame(&ws);
            assert!(
                Router::default()
                    .route(InputEvent::Bytes(b"x".to_vec()), &list)
                    .is_empty()
            );
            assert_eq!(
                actions(Router::default().route(InputEvent::Bytes(b"\r".to_vec()), &list)),
                vec![Action::ReopenRequest(0)]
            );
            ws.apply(&Action::ReopenRequest(0)).unwrap();
            let popup = frame(&ws);
            let text = popup
                .cells
                .iter()
                .map(|cell| cell.text.as_str())
                .collect::<String>();
            assert!(text.contains("My conversation") && text.contains("/project"));
            let bounds = dialog_bounds_for(popup.cols, popup.rows, DialogKind::ReopenConfirm);
            let controls = reopen_buttons(bounds, labels.len());
            for pair in controls.windows(2) {
                assert_eq!(pair[0].y, pair[1].y);
                assert!(pair[0].x + pair[0].cols < pair[1].x);
                assert_ne!(
                    popup.cells[usize::from(pair[0].y * popup.cols + pair[0].x)].bg,
                    popup.cells[usize::from(pair[1].y * popup.cols + pair[1].x)].bg
                );
            }
            for (index, rect) in controls.into_iter().enumerate() {
                let label = (rect.y..rect.y + rect.rows)
                    .map(|y| {
                        popup.cells[usize::from(y * popup.cols + rect.x)
                            ..usize::from(y * popup.cols + rect.x + rect.cols)]
                            .iter()
                            .map(|cell| cell.text.as_str())
                            .collect::<String>()
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
                    .replace('›', "");
                let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
                assert!(
                    label == labels[index]
                        || (labels[index] == "Open conversation picker" && label == "Pick session"),
                    "unexpected label: {label}"
                );
                let point = Point {
                    x: rect.x + 1,
                    y: rect.y,
                };
                assert_eq!(hover::target(&popup, point), Some(rect));
                assert_eq!(
                    actions(Router::default().route(click(point), &popup)),
                    vec![expected[index].clone()]
                );
                ws.apply(&Action::DialogPick(index)).unwrap();
                assert_eq!(
                    actions(
                        Router::default().route(InputEvent::Bytes(b"\r".to_vec()), &frame(&ws))
                    ),
                    vec![expected[index].clone()]
                );
            }
            ws.apply(&Action::DialogClose).unwrap();
            assert_eq!(ws.ui.dialog.unwrap().kind, DialogKind::Recovery);
            assert_eq!(ws.ui.closed_tabs.len(), 1);
        }
    }
}

#[test]
fn agents_action_button_distinguishes_open_from_unpark_and_cancel_returns_to_agents() {
    use kelpmux::native::{
        ui::DialogKind,
        workspace::{dialog_bounds_for, parked_cards, session_control},
    };
    let mut ws = workspace((120, 40), (2, 1));
    for pane in &mut ws.panes {
        pane.kind = Some(Kind::Codex);
    }
    ws.apply(&Action::Park(2)).unwrap();
    ws.apply(&Action::Agents(AgentFilter::All)).unwrap();
    let f = frame(&ws);
    let text = f
        .cells
        .iter()
        .map(|cell| cell.text.as_str())
        .collect::<String>();
    assert!(text.contains("Open tab") && text.contains("Unpark"));
    let bounds = dialog_bounds_for(f.cols, f.rows, DialogKind::Agents);
    let rect = parked_cards(bounds, 0, 2)[1].1;
    assert_eq!(
        actions(Router::default().route(
            click(Point {
                x: rect.x + 2,
                y: rect.y
            }),
            &f
        )),
        vec![Action::DialogPick(1)]
    );
    let control = session_control(rect);
    let requested = actions(Router::default().route(
        click(Point {
            x: control.x,
            y: control.y,
        }),
        &f,
    ));
    assert_eq!(requested, vec![Action::RestoreRequest(2)]);
    for action in requested {
        ws.apply(&action).unwrap();
    }
    for action in actions(Router::default().route(InputEvent::Bytes(vec![27]), &frame(&ws))) {
        ws.apply(&action).unwrap();
    }
    assert_eq!(ws.ui.dialog.unwrap().kind, DialogKind::Agents);
    assert_eq!(ws.ui.dialog.unwrap().selection, 1);
    assert!(ws.panes[1].parked);
}

#[test]
fn settings_desktop_notification_and_event_rows_fit_and_act() {
    use kelpmux::native::{
        hover,
        ui::{DesktopNotifications, DialogKind, NotificationEvent, UiConfig},
        workspace::{
            CONFIG_DESKTOP, CONFIG_EVENTS, accent_targets, config_targets, desktop_targets,
            dialog_bounds_for, event_targets,
        },
    };
    let config = serde_json::from_str::<UiConfig>("{}").unwrap();
    assert_eq!(config.desktop_notifications, DesktopNotifications::Auto);
    assert!(
        NotificationEvent::ALL
            .iter()
            .all(|event| config.notification_events.enabled(*event))
    );
    // Defaults are not written, so older TUIs keep reading the settings.
    let saved = serde_json::to_string(&config).unwrap();
    assert!(!saved.contains("desktop") && !saved.contains("notification_events"));
    let mut changed = config.clone();
    changed.desktop_notifications = DesktopNotifications::Osc777;
    changed.notification_events.toggle(NotificationEvent::Bell);
    let saved = serde_json::to_string(&changed).unwrap();
    assert!(
        saved.contains(r#""desktop_notifications":"osc777""#),
        "{saved}"
    );
    assert_eq!(serde_json::from_str::<UiConfig>(&saved).unwrap(), changed);

    for size in [(40, 10), (60, 14), (80, 18), (80, 20), (120, 40)] {
        let mut ws = workspace(size, (2, 1));
        ws.apply(&Action::Config).unwrap();
        let bounds = dialog_bounds_for(ws.cols, ws.rows, DialogKind::Config);
        let desktop = desktop_targets(bounds);
        let events = event_targets(bounds);
        let mut rects: Vec<Rect> = config_targets(bounds).iter().map(|t| t.2).collect();
        rects.extend(desktop.iter().map(|t| t.1));
        rects.extend(events.iter().map(|t| t.1));
        rects.extend(accent_targets(bounds).iter().map(|t| t.1));
        for (index, rect) in rects.iter().enumerate() {
            assert!(rect.cols > 0, "{size:?}");
            assert!(rect.x >= bounds.x && rect.x + rect.cols <= bounds.x + bounds.cols);
            assert!(
                rect.y > bounds.y && rect.y + rect.rows < bounds.y + bounds.rows,
                "{size:?} {rect:?} {bounds:?}"
            );
            for other in &rects[index + 1..] {
                let apart = rect.x + rect.cols <= other.x
                    || other.x + other.cols <= rect.x
                    || rect.y + rect.rows <= other.y
                    || other.y + other.rows <= rect.y;
                assert!(apart, "{size:?} {rect:?} overlaps {other:?}");
            }
        }
        let f = frame(&ws);
        let row: String = {
            let rect = desktop[0].1;
            f.cells[usize::from(rect.y * f.cols + rect.x)
                ..usize::from(rect.y * f.cols + rect.x + rect.cols)]
                .iter()
                .map(|c| c.text.as_str())
                .collect()
        };
        assert!(row.contains('●'), "{size:?} {row:?}");
        for (mode, rect) in &desktop {
            let point = Point {
                x: rect.x,
                y: rect.y,
            };
            assert_eq!(hover::target(&f, point), Some(*rect));
            let routed = actions(Router::default().route(click(point), &f));
            if *mode == ws.ui.config.desktop_notifications {
                assert_eq!(routed, vec![Action::DialogPick(CONFIG_DESKTOP)]);
            } else {
                assert_eq!(
                    routed,
                    vec![
                        Action::DesktopNotificationsSet(*mode),
                        Action::DialogPick(CONFIG_DESKTOP)
                    ]
                );
            }
        }
        for (index, (event, rect)) in events.iter().enumerate() {
            let point = Point {
                x: rect.x + rect.cols - 1,
                y: rect.y,
            };
            let f = frame(&ws);
            assert_eq!(hover::target(&f, point), Some(*rect));
            for action in actions(Router::default().route(click(point), &f)) {
                ws.apply(&action).unwrap();
            }
            assert!(!ws.ui.config.notification_events.enabled(*event));
            assert_eq!(ws.ui.dialog.unwrap().selection, CONFIG_EVENTS + index);
            // Enter toggles the selected event back on.
            for action in
                actions(Router::default().route(InputEvent::Bytes(vec![b'\r']), &frame(&ws)))
            {
                ws.apply(&action).unwrap();
            }
            assert!(ws.ui.config.notification_events.enabled(*event));
        }
        // Enter on the Desktop row cycles its choices.
        ws.apply(&Action::DialogPick(CONFIG_DESKTOP)).unwrap();
        for expected in [
            DesktopNotifications::Osc9,
            DesktopNotifications::Osc777,
            DesktopNotifications::Off,
            DesktopNotifications::Auto,
        ] {
            for action in
                actions(Router::default().route(InputEvent::Bytes(vec![b'\r']), &frame(&ws)))
            {
                ws.apply(&action).unwrap();
            }
            assert_eq!(ws.ui.config.desktop_notifications, expected);
        }
    }
}
