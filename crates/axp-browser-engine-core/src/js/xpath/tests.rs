//! Comprehensive unit tests for XPath 1.0 evaluation, `XPathEvaluator`, `XPathResult`,
//! and `Document.prototype.{evaluate,createExpression,createNSResolver}`.

use crate::dom::parse_html_chunked;
use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

fn eval_ok(html: &str, script: &str) {
    let mut dom = parse_html_chunked(html);
    let mut realm = FrameJsRealm::new(1);
    let cache = FetchCacheMap::default();
    let outcome = realm
        .eval_script(
            &mut dom,
            script,
            JsLimits::default(),
            Some("https://example.test/"),
            None,
            &cache,
        )
        .expect("eval xpath test script");
    assert_eq!(outcome.console_logs, vec!["ok"]);
}

const SAMPLE_HTML: &str = r#"<!doctype html><html><body>
  <div id="root" class="wrap">
    <div class="a">
      <span data-n="1">alpha</span>
      <span data-n="2">  beta   gamma  </span>
    </div>
    <div class="b">
      <p id="target">hello world</p>
      <p>second</p>
      <p>third</p>
    </div>
    <ul>
      <li>10</li>
      <li>20</li>
      <li>30</li>
    </ul>
  </div>
</body></html>"#;

#[test]
fn xpath_result_types_and_constants() {
    eval_ok(
        SAMPLE_HTML,
        r#"
        var failed = [];
        function check(cond, label) { if (!cond) failed.push(label); }

        check(XPathResult.ANY_TYPE === 0, "ANY_TYPE");
        check(XPathResult.NUMBER_TYPE === 1, "NUMBER_TYPE");
        check(XPathResult.STRING_TYPE === 2, "STRING_TYPE");
        check(XPathResult.BOOLEAN_TYPE === 3, "BOOLEAN_TYPE");
        check(XPathResult.UNORDERED_NODE_ITERATOR_TYPE === 4, "UNORDERED_NODE_ITERATOR_TYPE");
        check(XPathResult.ORDERED_NODE_ITERATOR_TYPE === 5, "ORDERED_NODE_ITERATOR_TYPE");
        check(XPathResult.UNORDERED_NODE_SNAPSHOT_TYPE === 6, "UNORDERED_NODE_SNAPSHOT_TYPE");
        check(XPathResult.ORDERED_NODE_SNAPSHOT_TYPE === 7, "ORDERED_NODE_SNAPSHOT_TYPE");
        check(XPathResult.ANY_UNORDERED_NODE_TYPE === 8, "ANY_UNORDERED_NODE_TYPE");
        check(XPathResult.FIRST_ORDERED_NODE_TYPE === 9, "FIRST_ORDERED_NODE_TYPE");
        check(XPathResult.prototype.FIRST_ORDERED_NODE_TYPE === 9, "proto:const");

        var numRes = document.evaluate("count(//p)", document, null, XPathResult.NUMBER_TYPE, null);
        check(numRes instanceof XPathResult, "num:instanceof");
        check(numRes.resultType === XPathResult.NUMBER_TYPE, "num:type");
        check(numRes.numberValue === 3, "num:val");

        var strRes = document.evaluate("string(//p[@id='target'])", document, null, XPathResult.STRING_TYPE, null);
        check(strRes.resultType === XPathResult.STRING_TYPE && strRes.stringValue === "hello world", "str:val");

        var boolRes = document.evaluate("boolean(//div[@class='a'])", document, null, XPathResult.BOOLEAN_TYPE, null);
        check(boolRes.resultType === XPathResult.BOOLEAN_TYPE && boolRes.booleanValue === true, "bool:true");

        var boolFalse = document.evaluate("boolean(//nonexistent)", document, null, XPathResult.BOOLEAN_TYPE, null);
        check(boolFalse.booleanValue === false, "bool:false");

        var iterRes = document.evaluate("//div[@class='a']/span", document, null, XPathResult.ORDERED_NODE_ITERATOR_TYPE, null);
        var collected = [];
        var n;
        while ((n = iterRes.iterateNext()) !== null) {
            collected.push(n.getAttribute("data-n"));
        }
        check(collected.join(",") === "1,2", "iter:values");

        var snapRes = document.evaluate("//p", document, null, XPathResult.ORDERED_NODE_SNAPSHOT_TYPE, null);
        check(snapRes.snapshotLength === 3, "snap:len");
        check(snapRes.snapshotItem(0).id === "target", "snap:0");
        check(snapRes.snapshotItem(2).textContent === "third", "snap:2");
        check(snapRes.snapshotItem(99) === null, "snap:oob");

        var firstRes = document.evaluate("//p", document, null, XPathResult.FIRST_ORDERED_NODE_TYPE, null);
        check(firstRes.singleNodeValue.id === "target", "first:val");

        var anyNum = document.evaluate("1 + 2 * 3", document, null, XPathResult.ANY_TYPE, null);
        check(anyNum.resultType === XPathResult.NUMBER_TYPE && anyNum.numberValue === 7, "any:num");

        var anyStr = document.evaluate("concat('a', 'b', 'c')", document, null, XPathResult.ANY_TYPE, null);
        check(anyStr.resultType === XPathResult.STRING_TYPE && anyStr.stringValue === "abc", "any:str");

        var anyBool = document.evaluate("1 < 2 and 3 >= 3", document, null, XPathResult.ANY_TYPE, null);
        check(anyBool.resultType === XPathResult.BOOLEAN_TYPE && anyBool.booleanValue === true, "any:bool");

        var anyNodes = document.evaluate("//span", document, null, XPathResult.ANY_TYPE, null);
        check(anyNodes.resultType === XPathResult.UNORDERED_NODE_ITERATOR_TYPE, "any:nodes");

        console.log(failed.length === 0 ? "ok" : "fail:" + failed.join(","));
        "#,
    );
}

#[test]
fn xpath_axes_predicates_union_and_functions() {
    eval_ok(
        SAMPLE_HTML,
        r#"
        var failed = [];
        function check(cond, label) { if (!cond) failed.push(label); }

        var parentId = document.evaluate("//p[@id='target']/../@class", document, null, XPathResult.STRING_TYPE, null).stringValue;
        check(parentId === "b", "parent-attr");

        var sib = document.evaluate("//p[@id='target']/following-sibling::p[1]", document, null, XPathResult.FIRST_ORDERED_NODE_TYPE, null).singleNodeValue;
        check(sib && sib.textContent === "second", "following-sibling");

        var lastP = document.evaluate("//div[@class='b']/p[position() = last()]", document, null, XPathResult.FIRST_ORDERED_NODE_TYPE, null).singleNodeValue;
        check(lastP && lastP.textContent === "third", "position-last");

        var txt = document.evaluate("normalize-space(//span[@data-n='2']/text())", document, null, XPathResult.STRING_TYPE, null).stringValue;
        check(txt === "beta gamma", "normalize-space-text");

        var hasHello = document.evaluate("contains(//p[@id='target'], 'world')", document, null, XPathResult.BOOLEAN_TYPE, null).booleanValue;
        check(hasHello === true, "contains");

        var unionSnap = document.evaluate("//span | //div[@class='b']/p[@id='target']", document, null, XPathResult.ORDERED_NODE_SNAPSHOT_TYPE, null);
        check(unionSnap.snapshotLength === 3, "union:len");
        check(unionSnap.snapshotItem(2).id === "target", "union:order");

        var sumVal = document.evaluate("sum(//li)", document, null, XPathResult.NUMBER_TYPE, null).numberValue;
        check(sumVal === 60, "sum");

        var arith = document.evaluate("round(3.6) + floor(2.9) + ceiling(1.1) + (10 mod 3) + (10 div 2)", document, null, XPathResult.NUMBER_TYPE, null).numberValue;
        check(arith === 4 + 2 + 2 + 1 + 5, "arith");

        var rel = document.evaluate("div[@class='a']/span[1]", document.getElementById("root"), null, XPathResult.FIRST_ORDERED_NODE_TYPE, null).singleNodeValue;
        check(rel && rel.textContent === "alpha", "relative-context");

        console.log(failed.length === 0 ? "ok" : "fail:" + failed.join(","));
        "#,
    );
}

#[test]
fn xpath_evaluator_expression_resolver_and_errors() {
    eval_ok(
        SAMPLE_HTML,
        r#"
        var failed = [];
        function check(cond, label) { if (!cond) failed.push(label); }

        var ev = new XPathEvaluator();
        check(ev instanceof XPathEvaluator, "ev:instanceof");
        check(XPathEvaluator.length === 0, "ev:length");
        check(ev.createNSResolver(document) === document, "ev:ns-resolver");
        check(document.createNSResolver(document.body) === document.body, "doc:ns-resolver");

        var expr = document.createExpression("//p[@id='target']", null);
        var res = expr.evaluate(document, XPathResult.FIRST_ORDERED_NODE_TYPE, null);
        check(res instanceof XPathResult && res.singleNodeValue.id === "target", "createExpression");

        var evRes = ev.evaluate("concat('x', 'y')", document, null, XPathResult.STRING_TYPE, null);
        check(evRes.stringValue === "xy", "ev:evaluate");

        var syntaxErr = false;
        try {
            document.evaluate("//div[", document, null, XPathResult.ANY_TYPE, null);
        } catch (e) {
            syntaxErr = e.name === "SyntaxError";
        }
        check(syntaxErr, "syntax-error");

        var typeErr = false;
        try {
            evRes.numberValue;
        } catch (e) {
            typeErr = e.name === "TypeError";
        }
        check(typeErr, "wrong-type-getter");

        var iter = document.evaluate("//p", document, null, XPathResult.ORDERED_NODE_ITERATOR_TYPE, null);
        check(iter.invalidIteratorState === false, "iter:valid-before");
        var extra = document.createElement("p");
        document.body.appendChild(extra);
        check(iter.invalidIteratorState === true, "iter:invalid-after");
        var invalidErr = false;
        try {
            iter.iterateNext();
        } catch (e) {
            invalidErr = e.name === "InvalidStateError";
        }
        check(invalidErr, "iter:invalid-state-err");

        console.log(failed.length === 0 ? "ok" : "fail:" + failed.join(","));
        "#,
    );
}
