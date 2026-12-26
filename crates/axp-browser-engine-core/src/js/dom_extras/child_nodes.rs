//! Thin delegation to the shared [`crate::js::live_collections`] module for `Node.prototype.childNodes`.

use ecmar::{EcmaResult, JsValue, Vm};

pub(in crate::js::dom_extras) use crate::js::live_collections::alloc_js_values_iterator;
use crate::js::live_collections::{
    LiveCollectionKind, LiveCollectionSlot, get_element_collection_cached,
};

/// Return a `WeakMap`-cached live `NodeList` proxy for `this.childNodes`.
pub(crate) fn el_get_child_nodes(vm: &mut Vm, t: JsValue, _a: &[JsValue]) -> EcmaResult<JsValue> {
    get_element_collection_cached(
        vm,
        t,
        LiveCollectionSlot::ChildNodes,
        LiveCollectionKind::ChildNodes,
    )
}
