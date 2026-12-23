use rune::{AutoComplete, Current, Cursor, El, HasPopup, IntoPressHandler};
use rune_kit::Kit;

pub(crate) fn status_region(el: El) -> El {
    el.role("status")
}

pub(crate) fn alert_banner(el: El) -> El {
    el.role("alert")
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

pub(crate) fn accessible_combobox_input(
    el: El,
    label: impl Into<String>,
    expanded: bool,
    controls: Option<&str>,
    active_descendant: Option<&str>,
) -> El {
    let mut input = el
        .role("combobox")
        .label(label)
        .has_popup(HasPopup::Listbox)
        .auto_complete(AutoComplete::List)
        .expanded(expanded);
    if let Some(listbox_key) = controls {
        input = input.controls(listbox_key);
    }
    if expanded && let Some(active_key) = active_descendant {
        input = input.active_descendant(active_key);
    }
    input
}

pub(crate) fn accessible_listbox(el: El, label: impl Into<String>) -> El {
    el.role("listbox").label(label)
}

pub(crate) fn accessible_listbox_option<M>(
    el: El,
    label: impl Into<String>,
    selected: bool,
    enabled: bool,
    k: &Kit,
    on_press: impl IntoPressHandler<M>,
) -> El {
    let option = el
        .role("option")
        .label(label)
        .checked(selected)
        .a11y_selected(selected);
    if !enabled {
        return option.disabled(true);
    }
    let option = option
        .focusable(true)
        .press_on_return()
        .cursor(Cursor::Pointer)
        .on_press(on_press);
    k.focus_ring(option, 2.0, 2.0)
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
                .child(col().key("panel-files").child(text("Panel")))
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
                            },
                            &k,
                            |_: &mut TestState| {},
                        ))
                        .child(accessible_tree_row(
                            row().key("tree-symlink-cycle"),
                            "loop (Symlink loop skipped)",
                            TreeRowA11y {
                                depth: 1,
                                expanded: Some(false),
                                loading: false,
                                selected: false,
                                enabled: false,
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

        let disc_open = find_node(&tree, "disclosure-open").expect("open disclosure");
        assert!(node_states(disc_open).contains(&"expanded"));

        let disc_closed = find_node(&tree, "disclosure-closed").expect("closed disclosure");
        assert!(node_states(disc_closed).contains(&"collapsed"));

        let card = find_node(&tree, "card-btn").expect("interactive card");
        assert_eq!(card["role"], "button");
        assert_eq!(card["name"], "Edit Rust code block");
    }

    #[test]
    fn shared_combobox_listbox_and_option_helpers_emit_expected_semantics() {
        use rune::{TextEdit, TextStyle, text_input};

        struct ComboState {
            open_query: TextEdit,
            closed_query: TextEdit,
        }

        fn combo_view(s: &ComboState, _cx: &mut Cx<ComboState>) -> El {
            let k = crate::kit(false);
            let style = TextStyle::new(14.0, 400.0);
            col()
                .key("root")
                .w_full()
                .h_full()
                .child(accessible_combobox_input(
                    text_input(&s.open_query, style)
                        .single_line()
                        .key("combo-open")
                        .size(220.0, 28.0)
                        .on_edit(|s: &mut ComboState| &mut s.open_query),
                    "Command Palette",
                    true,
                    Some("combo-listbox"),
                    Some("opt-selected"),
                ))
                .child(accessible_combobox_input(
                    text_input(&s.closed_query, style)
                        .single_line()
                        .key("combo-closed")
                        .size(220.0, 28.0)
                        .on_edit(|s: &mut ComboState| &mut s.closed_query),
                    "Quick Switcher",
                    false,
                    Some("combo-listbox"),
                    Some("opt-selected"),
                ))
                .child(
                    accessible_listbox(col().key("combo-listbox"), "Suggestions")
                        .child(accessible_listbox_option(
                            row().key("opt-selected").child(text("Alpha").a11y_hidden()),
                            "Alpha",
                            true,
                            true,
                            &k,
                            |_: &mut ComboState| {},
                        ))
                        .child(accessible_listbox_option(
                            row()
                                .key("opt-unselected")
                                .child(text("Beta").a11y_hidden()),
                            "Beta",
                            false,
                            true,
                            &k,
                            |_: &mut ComboState| {},
                        ))
                        .child(accessible_listbox_option(
                            row().key("opt-disabled").child(text("Gamma").a11y_hidden()),
                            "Gamma",
                            false,
                            false,
                            &k,
                            |_: &mut ComboState| {},
                        )),
                )
        }

        let mut rt = Runtime::new(
            ComboState {
                open_query: TextEdit::new("al"),
                closed_query: TextEdit::new(""),
            },
            combo_view,
            (640.0, 480.0),
            Env {
                system_dark: false,
                scale: 1.0,
            },
        );
        rt.frame(1.0 / 60.0);

        let tree = rt.accessibility_json();

        let combo_open = find_node(&tree, "combo-open").expect("open combobox");
        assert_eq!(combo_open["role"], "editable-combo-box");
        assert_eq!(combo_open["name"], "Command Palette");
        assert_eq!(combo_open["hasPopup"], "listbox");
        assert_eq!(combo_open["autoComplete"], "list");
        assert_eq!(combo_open["controls"], serde_json::json!(["combo-listbox"]));
        assert_eq!(combo_open["activeDescendant"], "opt-selected");
        assert!(node_states(combo_open).contains(&"expanded"));

        let combo_closed = find_node(&tree, "combo-closed").expect("closed combobox");
        assert_eq!(combo_closed["role"], "editable-combo-box");
        assert_eq!(combo_closed["name"], "Quick Switcher");
        assert!(node_states(combo_closed).contains(&"collapsed"));
        assert!(
            combo_closed.get("activeDescendant").is_none(),
            "collapsed combobox must not expose activeDescendant"
        );

        let listbox = find_node(&tree, "combo-listbox").expect("listbox");
        assert_eq!(listbox["role"], "list-box");
        assert_eq!(listbox["name"], "Suggestions");

        let opt_sel = find_node(&tree, "opt-selected").expect("selected option");
        assert_eq!(opt_sel["role"], "list-box-option");
        assert_eq!(opt_sel["name"], "Alpha");
        assert!(node_states(opt_sel).contains(&"selected"));

        let opt_unsel = find_node(&tree, "opt-unselected").expect("unselected option");
        assert_eq!(opt_unsel["role"], "list-box-option");
        assert_eq!(opt_unsel["name"], "Beta");
        assert!(node_states(opt_unsel).contains(&"unselected"));

        let opt_dis = find_node(&tree, "opt-disabled").expect("disabled option");
        assert_eq!(opt_dis["role"], "list-box-option");
        assert!(node_states(opt_dis).contains(&"disabled"));
    }
}
