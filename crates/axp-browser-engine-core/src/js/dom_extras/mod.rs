//! Additional standard DOM and Window APIs (`matchMedia`, `getComputedStyle`,
//! `className`, `innerHTML`, `style`, `append`, `removeChild`, `firstChild`,
//! `createElementNS`, `setAttributeNS`, `documentElement`, layout metrics, and
//! `console` methods).

mod element;
mod style;
mod traversal;
mod window;

pub(crate) use element::{attach_extra_element_apis, build_extra_element_accessors};
pub(crate) use window::{
    document_create_element_ns, document_get_document_element, install_console_extras,
    install_window_extras,
};
