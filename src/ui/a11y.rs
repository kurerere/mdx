use rune::{Current, Cursor, El, IntoPressHandler};
use rune_kit::Kit;

pub(crate) fn status_region(el: El) -> El {
    el.role("status")
}

pub(crate) fn alert_banner(el: El) -> El {
    el.role("alert")
}

pub(crate) fn accessible_tabpanel(el: El, key: impl Into<String>, label: impl Into<String>) -> El {
    el.key(key.into()).role("tabpanel").label(label)
}

pub(crate) fn accessible_input_shell(el: El, k: &Kit) -> El {
    k.focus_ring(el, 2.0, 2.0).focus_ring_always()
}

pub(crate) fn accessible_input_shell_for(el: El, input_key: impl Into<String>, k: &Kit) -> El {
    el.focus_ring_for(input_key, 2.0, 2.0, k.c.border_focus)
        .focus_ring_always()
}

pub(crate) fn accessible_button<M>(
    el: El,
    label: impl Into<String>,
    enabled: bool,
    k: &Kit,
    on_press: impl IntoPressHandler<M>,
) -> El {
    let button = el.role("button").label(label);
    if !enabled {
        return button.disabled(true);
    }
    let button = button
        .focusable(true)
        .press_on_return()
        .cursor(Cursor::Pointer)
        .on_press(on_press);
    k.focus_ring(button, 2.0, 2.0)
}

pub(crate) fn accessible_toggle_button<M>(
    el: El,
    label: impl Into<String>,
    pressed: bool,
    enabled: bool,
    k: &Kit,
    on_press: impl IntoPressHandler<M>,
) -> El {
    with_pressed_state(accessible_button(el, label, enabled, k, on_press), pressed)
}

pub(crate) fn accessible_option_button<M>(
    el: El,
    label: impl Into<String>,
    selected: bool,
    enabled: bool,
    k: &Kit,
    on_press: impl IntoPressHandler<M>,
) -> El {
    with_selected_state(accessible_button(el, label, enabled, k, on_press), selected)
}

pub(crate) fn accessible_expandable_button<M>(
    el: El,
    label: impl Into<String>,
    expanded: bool,
    enabled: bool,
    k: &Kit,
    on_press: impl IntoPressHandler<M>,
) -> El {
    with_expanded_state(accessible_button(el, label, enabled, k, on_press), expanded)
}

pub(crate) fn accessible_checkbox<M>(
    el: El,
    label: impl Into<String>,
    checked: bool,
    enabled: bool,
    k: &Kit,
    on_press: impl IntoPressHandler<M>,
) -> El {
    let checkbox = el.role("checkbox").label(label).checked(checked);
    if !enabled {
        return checkbox.disabled(true);
    }
    let checkbox = checkbox
        .focusable(true)
        .press_on_return()
        .cursor(Cursor::Pointer)
        .on_press(on_press);
    k.focus_ring(checkbox, 2.0, 2.0)
}

pub(crate) fn accessible_progressbar(
    el: El,
    label: impl Into<String>,
    value: f64,
    min: f64,
    max: f64,
    value_text: impl Into<String>,
) -> El {
    el.role("progressbar")
        .label(label)
        .range_value(value, min, max)
        .a11y_value(value_text)
}

pub(crate) fn accessible_image(el: El, alt: impl Into<String>) -> El {
    el.role("img").label(alt)
}

pub(crate) fn with_pressed_state(el: El, pressed: bool) -> El {
    el.checked(pressed)
}

pub(crate) fn with_selected_state(el: El, selected: bool) -> El {
    el.a11y_selected(selected)
}

pub(crate) fn with_expanded_state(el: El, expanded: bool) -> El {
    el.expanded(expanded)
}

pub(crate) fn accessible_tab<M>(
    el: El,
    label: impl Into<String>,
    selected: bool,
    controls: Option<&str>,
    enabled: bool,
    k: &Kit,
    on_press: impl IntoPressHandler<M>,
) -> El {
    let mut tab = el
        .role("tab")
        .label(label)
        .checked(selected)
        .a11y_selected(selected);
    if let Some(panel_key) = controls {
        tab = tab.controls(panel_key);
    }
    if !enabled {
        return tab.disabled(true);
    }
    let tab = tab
        .focusable(true)
        .press_on_return()
        .cursor(Cursor::Pointer)
        .on_press(on_press);
    k.focus_ring(tab, 2.0, 2.0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TreeRowA11y {
    pub depth: usize,
    pub expanded: Option<bool>,
    pub loading: bool,
    pub selected: bool,
    pub enabled: bool,
    /// When `enabled` is `false` and `focusable_when_disabled` is `true`, the row uses
    /// `aria_disabled(true)` + `focusable(true)` + `k.focus_ring(...)` while omitting
    /// primary activation (`press_on_return` / `on_press`) so keyboard users can still
    /// focus the row and invoke secondary actions such as `Shift+F10` context menus.
    pub focusable_when_disabled: bool,
}

pub(crate) fn accessible_tree_row<M>(
    el: El,
    label: impl Into<String>,
    state: TreeRowA11y,
    k: &Kit,
    on_press: impl IntoPressHandler<M>,
) -> El {
    let mut row = el
        .role("treeitem")
        .label(label)
        .level((state.depth as u32).saturating_add(1))
        .a11y_selected(state.selected);
    if let Some(open) = state.expanded {
        row = row.expanded(open);
    }
    if state.loading {
        row = row.busy(true);
    }
    if state.selected {
        row = row.current(Current::Location);
    }
    if !state.enabled {
        if state.focusable_when_disabled {
            return k.focus_ring(row.aria_disabled(true).focusable(true), 2.0, 2.0);
        }
        return row.disabled(true);
    }
    let row = row
        .focusable(true)
        .press_on_return()
        .cursor(Cursor::Pointer)
        .on_press(on_press);
    k.focus_ring(row, 2.0, 2.0)
}

pub(crate) fn accessible_disclosure_button(el: El, expanded: bool, controls: Option<&str>) -> El {
    let el = with_expanded_state(el, expanded);
    if let Some(target_key) = controls {
        el.controls(target_key)
    } else {
        el
    }
}

pub(crate) fn accessible_interactive_card(el: El, label: impl Into<String>, k: &Kit) -> El {
    k.focus_ring(
        el.role("button")
            .label(label)
            .focusable(true)
            .press_on_return(),
        2.0,
        2.0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Cx, Env, Orientation, Runtime, col, row, text};
    use rune_kit::Button;

    fn find_node<'a>(node: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
        if node.get("key").and_then(|v| v.as_str()) == Some(key) {
            return Some(node);
        }
        node.get("children")
            .and_then(|v| v.as_array())
            .and_then(|children| children.iter().find_map(|child| find_node(child, key)))
    }

    fn node_states(node: &serde_json::Value) -> Vec<&str> {
        node.get("states")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default()
    }

    #[test]
    fn shared_a11y_helpers_emit_expected_roles_and_states() {
        #[derive(Default)]
        struct TestState;

        fn test_view(_s: &TestState, _cx: &mut Cx<TestState>) -> El {
            let k = crate::kit(false);
            col()
                .key("root")
                .w_full()
                .h_full()
                .child(
                    row()
                        .key("tabs")
                        .role("tablist")
                        .orientation(Orientation::Horizontal)
                        .child(accessible_tab(
                            row().key("tab-selected").child(text("Files").a11y_hidden()),
                            "Files",
                            true,
                            Some("panel-files"),
                            true,
                            &k,
                            |_: &mut TestState| {},
                        ))
                        .child(accessible_tab(
                            row()
                                .key("tab-unselected")
                                .child(text("Outline").a11y_hidden()),
                            "Outline",
                            false,
                            None,
                            true,
                            &k,
                            |_: &mut TestState| {},
                        ))
                        .child(accessible_tab(
                            row()
                                .key("tab-disabled")
                                .child(text("Disabled").a11y_hidden()),
                            "Disabled",
                            false,
                            None,
                            false,
                            &k,
                            |_: &mut TestState| {},
                        )),
                )
                .child(accessible_tabpanel(
                    col().child(text("Panel")),
                    "panel-files",
                    "Files",
                ))
                .child(
                    col()
                        .key("tree")
                        .role("tree")
                        .child(accessible_tree_row(
                            row().key("tree-folder-loading"),
                            "Folder src",
                            TreeRowA11y {
                                depth: 0,
                                expanded: Some(true),
                                loading: true,
                                selected: false,
                                enabled: true,
                                focusable_when_disabled: false,
                            },
                            &k,
                            |_: &mut TestState| {},
                        ))
                        .child(accessible_tree_row(
                            row().key("tree-file-active"),
                            "Open file main.rs",
                            TreeRowA11y {
                                depth: 2,
                                expanded: None,
                                loading: false,
                                selected: true,
                                enabled: true,
                                focusable_when_disabled: false,
                            },
                            &k,
                            |_: &mut TestState| {},
                        ))
                        .child(accessible_tree_row(
                            row().key("tree-symlink-cycle").size(120.0, 24.0),
                            "loop (Symlink loop skipped)",
                            TreeRowA11y {
                                depth: 1,
                                expanded: Some(false),
                                loading: false,
                                selected: false,
                                enabled: false,
                                focusable_when_disabled: true,
                            },
                            &k,
                            |_: &mut TestState| {},
                        ))
                        .child(accessible_tree_row(
                            row().key("tree-disabled-static").size(120.0, 24.0),
                            "Disabled item",
                            TreeRowA11y {
                                depth: 1,
                                expanded: None,
                                loading: false,
                                selected: false,
                                enabled: false,
                                focusable_when_disabled: false,
                            },
                            &k,
                            |_: &mut TestState| {},
                        )),
                )
                .child(accessible_disclosure_button(
                    Button::new("Details")
                        .on_press(|_: &mut TestState| {})
                        .build(&k)
                        .key("disclosure-open"),
                    true,
                    Some("disclosure-panel"),
                ))
                .child(accessible_disclosure_button(
                    Button::new("Details")
                        .on_press(|_: &mut TestState| {})
                        .build(&k)
                        .key("disclosure-closed"),
                    false,
                    None,
                ))
                .child(col().key("disclosure-panel").child(text("Detail body")))
                .child(accessible_interactive_card(
                    col()
                        .key("card-btn")
                        .on_press(|_: &mut TestState| {})
                        .child(text("Code")),
                    "Edit Rust code block",
                    &k,
                ))
        }

        let mut rt = Runtime::new(
            TestState,
            test_view,
            (640.0, 480.0),
            Env {
                system_dark: false,
                scale: 1.0,
            },
        );
        rt.frame(1.0 / 60.0);

        let tree = rt.accessibility_json();

        let tablist = find_node(&tree, "tabs").expect("tablist node");
        assert_eq!(tablist["role"], "tab-list");

        let tab_sel = find_node(&tree, "tab-selected").expect("selected tab");
        assert_eq!(tab_sel["role"], "tab");
        assert_eq!(tab_sel["name"], "Files");
        assert!(node_states(tab_sel).contains(&"selected"));

        let panel = find_node(&tree, "panel-files").expect("tabpanel node");
        assert_eq!(panel["role"], "tab-panel");
        assert_eq!(panel["name"], "Files");

        let tab_unsel = find_node(&tree, "tab-unselected").expect("unselected tab");
        assert_eq!(tab_unsel["role"], "tab");
        assert!(node_states(tab_unsel).contains(&"unselected"));

        let tab_dis = find_node(&tree, "tab-disabled").expect("disabled tab");
        assert_eq!(tab_dis["role"], "tab");
        assert!(node_states(tab_dis).contains(&"disabled"));

        let tree_node = find_node(&tree, "tree").expect("tree node");
        assert_eq!(tree_node["role"], "tree");

        let folder = find_node(&tree, "tree-folder-loading").expect("folder treeitem");
        assert_eq!(folder["role"], "tree-item");
        assert_eq!(folder["level"], 1);
        let folder_states = node_states(folder);
        assert!(folder_states.contains(&"expanded"));
        assert!(folder_states.contains(&"busy"));

        let file = find_node(&tree, "tree-file-active").expect("file treeitem");
        assert_eq!(file["role"], "tree-item");
        assert_eq!(file["level"], 3);
        let file_states = node_states(file);
        assert!(file_states.contains(&"selected"));
        assert!(!file_states.contains(&"expanded"));
        assert!(!file_states.contains(&"collapsed"));

        let cycle = find_node(&tree, "tree-symlink-cycle").expect("symlink cycle treeitem");
        assert_eq!(cycle["role"], "tree-item");
        assert_eq!(cycle["level"], 2);
        let cycle_states = node_states(cycle);
        assert!(cycle_states.contains(&"collapsed"));
        assert!(cycle_states.contains(&"disabled"));

        let static_dis =
            find_node(&tree, "tree-disabled-static").expect("static disabled treeitem");
        assert_eq!(static_dis["role"], "tree-item");
        assert!(node_states(static_dis).contains(&"disabled"));

        // Focusable-when-disabled row accepts keyboard focus while static disabled row does not.
        let focused_key = |rt: &Runtime<TestState>| {
            rt.elements()
                .into_iter()
                .find(|e| e.focused)
                .and_then(|e| e.key)
        };
        rt.update(|_, tx| tx.focus("tree-symlink-cycle", true));
        rt.frame(1.0 / 60.0);
        assert_eq!(focused_key(&rt).as_deref(), Some("tree-symlink-cycle"));
        rt.update(|_, tx| tx.focus("tree-disabled-static", true));
        rt.frame(1.0 / 60.0);
        assert_ne!(focused_key(&rt).as_deref(), Some("tree-disabled-static"));

        let disc_open = find_node(&tree, "disclosure-open").expect("open disclosure");
        assert!(node_states(disc_open).contains(&"expanded"));

        let disc_closed = find_node(&tree, "disclosure-closed").expect("closed disclosure");
        assert!(node_states(disc_closed).contains(&"collapsed"));

        let card = find_node(&tree, "card-btn").expect("interactive card");
        assert_eq!(card["role"], "button");
        assert_eq!(card["name"], "Edit Rust code block");
    }
}
