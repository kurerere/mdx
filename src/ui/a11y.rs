use rune::{
    AutoComplete, Current, Cursor, El, HasPopup, IntoPressHandler, Orientation, Tx, el, row, text,
};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

pub(crate) fn status_region(el: El) -> El {
    el.role("status")
}

pub(crate) fn live_status_region(key: impl Into<String>, message: Option<&str>) -> El {
    let mut live = el()
        .key(key.into())
        .size(0.0, 0.0)
        .pin(Some(0.0), Some(0.0), None, None);
    if let Some(msg) = message.filter(|m| !m.is_empty()) {
        live = live.label(msg.to_owned());
    }
    status_region(live)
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

fn accessible_choice_control<M>(
    el: El,
    role: &'static str,
    label: impl Into<String>,
    checked: Option<bool>,
    enabled: bool,
    k: &Kit,
    on_press: impl IntoPressHandler<M>,
) -> El {
    let mut control = el.role(role).label(label);
    if let Some(checked) = checked {
        control = control.checked(checked);
    }
    if !enabled {
        return control.disabled(true);
    }
    let control = control
        .focusable(true)
        .press_on_return()
        .cursor(Cursor::Pointer)
        .on_press(on_press);
    k.focus_ring(control, 2.0, 2.0)
}

pub(crate) fn accessible_menu_item<M>(
    el: El,
    label: impl Into<String>,
    enabled: bool,
    k: &Kit,
    on_press: impl IntoPressHandler<M>,
) -> El {
    accessible_choice_control(el, "menuitem", label, None, enabled, k, on_press)
}

pub(crate) fn accessible_menu_radio_item<M>(
    el: El,
    label: impl Into<String>,
    checked: bool,
    enabled: bool,
    k: &Kit,
    on_press: impl IntoPressHandler<M>,
) -> El {
    accessible_choice_control(
        el,
        "menuitemradio",
        label,
        Some(checked),
        enabled,
        k,
        on_press,
    )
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

pub(crate) fn with_radio_state(el: El, checked: bool) -> El {
    el.role("radio").checked(checked)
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

pub(crate) fn accessible_toolbar(el: El, label: impl Into<String>, orientation: Orientation) -> El {
    el.role("toolbar").label(label).orientation(orientation)
}

pub(crate) fn accessible_tree(el: El, label: impl Into<String>) -> El {
    el.role("tree").label(label)
}

pub(crate) fn accessible_menu(el: El, label: impl Into<String>) -> El {
    el.role("menu").label(label)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn accessible_popup_trigger<M>(
    el: El,
    label: impl Into<String>,
    expanded: bool,
    controls: Option<&str>,
    has_popup: HasPopup,
    enabled: bool,
    k: &Kit,
    on_press: impl IntoPressHandler<M>,
) -> El {
    let mut trigger = accessible_expandable_button(el, label, expanded, enabled, k, on_press)
        .has_popup(has_popup);
    if let Some(target_key) = controls {
        trigger = trigger.controls(target_key);
    }
    trigger
}

pub(crate) fn accessible_radio_group(el: El, label: impl Into<String>) -> El {
    el.role("radiogroup").label(label)
}

pub(crate) fn accessible_separator(
    el: El,
    label: impl Into<String>,
    orientation: Orientation,
    value: f64,
    min: f64,
    max: f64,
    value_text: impl Into<String>,
) -> El {
    el.role("separator")
        .orientation(orientation)
        .label(label)
        .range_value(value, min, max)
        .a11y_value(value_text)
        .focusable(true)
}

pub(crate) fn accessible_scroll_region(el: El, label: impl Into<String>, k: &Kit) -> El {
    k.focus_ring(el.role("region").label(label).focusable(true), 2.0, 2.0)
}

pub(crate) fn focus_after_action(tx: &mut Tx, target_key: impl Into<String>) {
    tx.focus(target_key.into(), true);
}

pub(crate) fn exit_block_editor_focus(tx: &mut Tx, target_key: impl Into<String>) {
    focus_after_action(tx, target_key);
}

pub(crate) fn block_copy_with_status(
    copy_button: El,
    status_key: impl Into<String>,
    copied: bool,
    copied_label: impl Into<String>,
) -> El {
    let mut live = el()
        .key(status_key.into())
        .size(0.0, 0.0)
        .pin(Some(0.0), Some(0.0), None, None);
    if copied {
        live = live.label(copied_label);
    }
    row()
        .center_y()
        .child(copy_button)
        .child(status_region(live))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CopyStatusTracker {
    copied_key: Option<String>,
}

impl CopyStatusTracker {
    pub(crate) fn mark_copied(&mut self, key: impl Into<String>) {
        self.copied_key = Some(key.into());
    }

    pub(crate) fn is_copied(&self, key: &str) -> bool {
        self.copied_key.as_deref() == Some(key)
    }

    pub(crate) fn clear_if(&mut self, key: &str) {
        if self.is_copied(key) {
            self.copied_key = None;
        }
    }
}

pub(crate) fn copy_details_with_status<S: 'static>(
    button_key: impl Into<String>,
    button_label: impl Into<String>,
    copied_label: impl Into<String>,
    detail: String,
    copied: bool,
    k: &Kit,
    mark_copied: impl Fn(&mut S, &str) + 'static,
) -> El {
    let key = button_key.into();
    let status_key = format!("{key}-status");
    let press_key = key.clone();
    let copied_label = copied_label.into();
    let btn = Button::new(button_label)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            tx.copy(&detail);
            mark_copied(s, &press_key);
        })
        .build(k)
        .key(key);

    let mut group = row().gap(6.0).center_y().child(btn);
    if copied {
        group = group.child(status_region(
            row()
                .key(status_key)
                .label(copied_label.clone())
                .center_y()
                .child(text(copied_label).font(k.ty.small).color(k.c.text_muted)),
        ));
    }
    group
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

    #[test]
    fn scroll_region_focus_after_action_and_copy_status_helpers_work() {
        #[derive(Default)]
        struct HelperState {
            swapped: bool,
            copy_status: CopyStatusTracker,
        }

        fn helper_view(s: &HelperState, _cx: &mut Cx<HelperState>) -> El {
            let k = crate::kit(false);
            let mut root = col()
                .key("root")
                .w_full()
                .h_full()
                .gap(8.0)
                .child(accessible_scroll_region(
                    col()
                        .key("test-scroll-region")
                        .h(80.0)
                        .child(text("Scrollable content")),
                    "Diff preview",
                    &k,
                ))
                .child(copy_details_with_status(
                    "test-copy-btn",
                    "Copy Details",
                    "Copied",
                    "detailed error trace".to_owned(),
                    s.copy_status.is_copied("test-copy-btn"),
                    &k,
                    |state: &mut HelperState, key| {
                        state.copy_status.mark_copied(key);
                    },
                ));

            if s.swapped {
                root = root.child(
                    Button::new("Cancel")
                        .on_press(|state: &mut HelperState, tx: &mut Tx| {
                            state.swapped = false;
                            focus_after_action(tx, "swap-primary");
                        })
                        .build(&k)
                        .key("swap-secondary"),
                );
            } else {
                root = root.child(
                    Button::new("Discard")
                        .on_press(|state: &mut HelperState, tx: &mut Tx| {
                            state.swapped = true;
                            focus_after_action(tx, "swap-secondary");
                        })
                        .build(&k)
                        .key("swap-primary"),
                );
            }
            root
        }

        let mut rt = Runtime::new(
            HelperState::default(),
            helper_view,
            (640.0, 480.0),
            Env {
                system_dark: false,
                scale: 1.0,
            },
        );
        rt.frame(1.0 / 60.0);

        // 1. accessible_scroll_region sets role("region"), focusable(true), and descriptive label.
        let scroll_info = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("test-scroll-region"))
            .expect("scroll region");
        assert!(scroll_info.focusable);
        let tree = rt.accessibility_json();
        let scroll_node = find_node(&tree, "test-scroll-region").expect("scroll a11y node");
        assert_eq!(scroll_node["role"], "region");
        assert_eq!(scroll_node["name"], "Diff preview");
        assert!(find_node(&tree, "test-copy-btn-status").is_none());

        // 2. copy_details_with_status emits status role without moving focus off the button.
        rt.update(|_, tx| tx.focus("test-copy-btn", true));
        rt.frame(1.0 / 60.0);
        rt.click("test-copy-btn");
        rt.frame(1.0 / 60.0);

        let tree_after_copy = rt.accessibility_json();
        let status_node =
            find_node(&tree_after_copy, "test-copy-btn-status").expect("copy status node");
        assert_eq!(status_node["role"], "status");
        assert_eq!(status_node["name"], "Copied");
        let focused_after_copy = rt
            .elements()
            .into_iter()
            .find(|e| e.focused)
            .and_then(|e| e.key);
        assert_eq!(focused_after_copy.as_deref(), Some("test-copy-btn"));

        // 3. focus_after_action transfers focus across in-place control swaps.
        rt.click("swap-primary");
        rt.frame(1.0 / 60.0);
        let focused_swapped = rt
            .elements()
            .into_iter()
            .find(|e| e.focused)
            .and_then(|e| e.key);
        assert_eq!(focused_swapped.as_deref(), Some("swap-secondary"));

        rt.click("swap-secondary");
        rt.frame(1.0 / 60.0);
        let focused_restored = rt
            .elements()
            .into_iter()
            .find(|e| e.focused)
            .and_then(|e| e.key);
        assert_eq!(focused_restored.as_deref(), Some("swap-primary"));
    }

    #[test]
    fn shared_toolbar_tree_and_separator_helpers_emit_expected_semantics() {
        #[derive(Default)]
        struct LayoutState;

        fn layout_view(_s: &LayoutState, _cx: &mut Cx<LayoutState>) -> El {
            let k = crate::kit(false);
            col()
                .key("root")
                .w_full()
                .h_full()
                .child(
                    accessible_toolbar(
                        row().key("test-toolbar"),
                        "Text formatting",
                        Orientation::Horizontal,
                    )
                    .child(accessible_button(
                        row().key("toolbar-btn").child(text("Bold").a11y_hidden()),
                        "Bold",
                        true,
                        &k,
                        |_: &mut LayoutState| {},
                    )),
                )
                .child(
                    accessible_tree(col().key("test-tree"), "Files").child(accessible_tree_row(
                        row()
                            .key("test-tree-item")
                            .child(text("README.md").a11y_hidden()),
                        "README.md",
                        TreeRowA11y {
                            depth: 0,
                            expanded: None,
                            loading: false,
                            selected: true,
                            enabled: true,
                            focusable_when_disabled: false,
                        },
                        &k,
                        |_: &mut LayoutState| {},
                    )),
                )
                .child(accessible_separator(
                    el().key("test-separator").size(8.0, 120.0),
                    "Resize outline",
                    Orientation::Vertical,
                    240.0,
                    160.0,
                    480.0,
                    "240 px",
                ))
        }

        let mut rt = Runtime::new(
            LayoutState,
            layout_view,
            (640.0, 480.0),
            Env {
                system_dark: false,
                scale: 1.0,
            },
        );
        rt.frame(1.0 / 60.0);

        let sep_info = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("test-separator"))
            .expect("separator element");
        assert!(sep_info.focusable);

        let tree = rt.accessibility_json();

        let toolbar = find_node(&tree, "test-toolbar").expect("toolbar node");
        assert_eq!(toolbar["role"], "toolbar");
        assert_eq!(toolbar["name"], "Text formatting");
        assert_eq!(toolbar["orientation"], "horizontal");

        let tree_node = find_node(&tree, "test-tree").expect("tree node");
        assert_eq!(tree_node["role"], "tree");
        assert_eq!(tree_node["name"], "Files");

        let sep = find_node(&tree, "test-separator").expect("separator node");
        assert_eq!(sep["role"], "splitter");
        assert_eq!(sep["name"], "Resize outline");
        assert_eq!(sep["orientation"], "vertical");
        assert_eq!(sep["range"][0], 240.0);
        assert_eq!(sep["range"][1], 160.0);
        assert_eq!(sep["range"][2], 480.0);
        assert_eq!(sep["value"], "240 px");
    }

    #[test]
    fn block_exit_focus_and_copy_status_helpers_work() {
        #[derive(Default)]
        struct BlockHelperState {
            editing: bool,
            copied: bool,
            focus_visible_on_card: Option<bool>,
        }

        fn block_helper_view(s: &BlockHelperState, _cx: &mut Cx<BlockHelperState>) -> El {
            let k = crate::kit(false);
            let copy_btn = Button::new(if s.copied { "Copied" } else { "Copy" })
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(|state: &mut BlockHelperState, tx: &mut Tx| {
                    tx.copy("fn main() {}");
                    state.copied = true;
                })
                .build(&k)
                .key("block-copy-btn");

            let body = if s.editing {
                Button::new("Done")
                    .on_press(|state: &mut BlockHelperState, tx: &mut Tx| {
                        state.editing = false;
                        exit_block_editor_focus(tx, "parent-block-card");
                    })
                    .build(&k)
                    .key("editor-done-btn")
            } else {
                accessible_interactive_card(
                    col()
                        .key("parent-block-card")
                        .size(160.0, 40.0)
                        .on_focus_change(|state: &mut BlockHelperState, focused, tx| {
                            if focused {
                                state.focus_visible_on_card = Some(tx.focus_visible());
                            }
                        })
                        .on_press(|state: &mut BlockHelperState| {
                            state.editing = true;
                        })
                        .child(text("Block body")),
                    "Edit block",
                    &k,
                )
            };

            col()
                .key("root")
                .w_full()
                .h_full()
                .gap(8.0)
                .child(
                    row()
                        .key("copy-wrapper")
                        .self_start()
                        .child(block_copy_with_status(
                            copy_btn,
                            "block-copy-status",
                            s.copied,
                            "Copied",
                        )),
                )
                .child(body)
        }

        let mut rt = Runtime::new(
            BlockHelperState {
                editing: true,
                copied: false,
                focus_visible_on_card: None,
            },
            block_helper_view,
            (640.0, 480.0),
            Env {
                system_dark: false,
                scale: 1.0,
            },
        );
        rt.frame(1.0 / 60.0);

        // 1. Live status region is mounted before copy and does not widen the copy wrapper.
        let btn_rect = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("block-copy-btn"))
            .expect("copy button")
            .rect;
        let wrapper_rect = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("copy-wrapper"))
            .expect("copy wrapper")
            .rect;
        assert!(
            (wrapper_rect[2] - btn_rect[2]).abs() < 0.5
                && (wrapper_rect[3] - btn_rect[3]).abs() < 0.5,
            "block_copy_with_status must not widen or heighten the copy button: btn={btn_rect:?} wrapper={wrapper_rect:?}"
        );

        let tree_before = rt.accessibility_json();
        let status_before = find_node(&tree_before, "block-copy-status")
            .expect("status live region should exist before copy");
        assert_eq!(status_before["role"], "status");
        assert_ne!(status_before["name"], "Copied");

        // 2. Activating copy populates role="status" with Copied while keeping focus on the button.
        rt.update(|_, tx| tx.focus("block-copy-btn", true));
        rt.frame(1.0 / 60.0);
        rt.click("block-copy-btn");
        rt.frame(1.0 / 60.0);

        let tree_after = rt.accessibility_json();
        let status_after =
            find_node(&tree_after, "block-copy-status").expect("status live region after copy");
        assert_eq!(status_after["role"], "status");
        assert_eq!(status_after["name"], "Copied");
        let focused_after_copy = rt
            .elements()
            .into_iter()
            .find(|e| e.focused)
            .and_then(|e| e.key);
        assert_eq!(focused_after_copy.as_deref(), Some("block-copy-btn"));

        // 3. exit_block_editor_focus returns keyboard focus with visible focus ring to parent card.
        rt.click("editor-done-btn");
        rt.frame(1.0 / 60.0);
        let focused_after_exit = rt
            .elements()
            .into_iter()
            .find(|e| e.focused)
            .and_then(|e| e.key);
        assert_eq!(focused_after_exit.as_deref(), Some("parent-block-card"));
        assert_eq!(
            rt.state.focus_visible_on_card,
            Some(true),
            "exit_block_editor_focus must restore keyboard focus ring visibility"
        );
    }

    #[test]
    fn shared_menu_popup_trigger_and_radio_group_helpers_emit_expected_semantics() {
        #[derive(Default)]
        struct PopupState {
            open: bool,
        }

        fn popup_view(s: &PopupState, _cx: &mut Cx<PopupState>) -> El {
            let k = crate::kit(false);
            let mut root = col()
                .key("root")
                .w_full()
                .h_full()
                .child(accessible_popup_trigger(
                    row().key("popup-trigger").child(text("Note").a11y_hidden()),
                    "Note — Change block type",
                    s.open,
                    Some("popup-menu"),
                    HasPopup::Menu,
                    true,
                    &k,
                    |s: &mut PopupState| s.open = !s.open,
                ))
                .child(
                    accessible_radio_group(row().key("attachment-radiogroup"), "Attachment Folder")
                        .child(with_radio_state(
                            row()
                                .key("opt-same")
                                .label("Same folder")
                                .child(text("Same folder").a11y_hidden()),
                            true,
                        )),
                );
            if s.open {
                root = root.child(accessible_menu(
                    col().key("popup-menu").child(text("Tip")),
                    "Change block type",
                ));
            }
            root
        }

        let mut rt = Runtime::new(
            PopupState::default(),
            popup_view,
            (640.0, 480.0),
            Env {
                system_dark: false,
                scale: 1.0,
            },
        );
        rt.frame(1.0 / 60.0);

        let closed_tree = rt.accessibility_json();
        let trigger = find_node(&closed_tree, "popup-trigger").expect("popup trigger");
        assert_eq!(trigger["role"], "button");
        assert_eq!(trigger["name"], "Note — Change block type");
        assert_eq!(trigger["hasPopup"], "menu");
        assert!(node_states(trigger).contains(&"collapsed"));

        let group = find_node(&closed_tree, "attachment-radiogroup").expect("radio group");
        assert_eq!(group["role"], "radio-group");
        assert_eq!(group["name"], "Attachment Folder");
        let radio = find_node(&closed_tree, "opt-same").expect("radio option");
        assert_eq!(radio["role"], "radio-button");
        assert!(node_states(radio).contains(&"checked"));

        rt.click("popup-trigger");
        rt.frame(1.0 / 60.0);

        let open_tree = rt.accessibility_json();
        let trigger_open = find_node(&open_tree, "popup-trigger").expect("open popup trigger");
        assert!(node_states(trigger_open).contains(&"expanded"));
        assert_eq!(trigger_open["hasPopup"], "menu");
        assert_eq!(trigger_open["controls"], serde_json::json!(["popup-menu"]));

        let menu = find_node(&open_tree, "popup-menu").expect("popup menu");
        assert_eq!(menu["role"], "menu");
        assert_eq!(menu["name"], "Change block type");
    }
}
