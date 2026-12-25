//! Installer entry point for remaining standard DOM, navigator, and window members.

use ecmar::{EcmaResult, Handle, Vm};

/// Install standard element, form, table, navigator, and window members.
pub(crate) fn install_std_members_apis(
    vm: &mut Vm,
    window: Handle,
    _doc: Handle,
    html_element_proto: Handle,
) -> EcmaResult<()> {
    let element_proto = crate::js::element::dom_prototypes(vm)
        .map(|p| p.element_proto)
        .unwrap_or(html_element_proto);
    super::element_std::install_element_std_members(vm, element_proto)?;
    super::html_element_std::install_html_element_std_members(vm, html_element_proto)?;
    super::form_table_std::install_form_table_std_members(vm, html_element_proto)?;
    super::nav_window_std::install_nav_window_std_members(vm, window)?;
    Ok(())
}
