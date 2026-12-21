use rune::{Cursor, El, IntoPressHandler};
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
