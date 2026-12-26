//! Tests for CSSOM at-rule objects, `CSSRule` constants, and `MediaList`.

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
        .expect("eval cssom rules test");
    assert_eq!(outcome.console_logs, vec!["ok"]);
}

#[test]
fn css_rule_constants_and_media_list() {
    eval_ok(
        r#"<!doctype html><head><style></style></head><body></body>"#,
        r#"
        var failed = [];
        function check(cond, label) { if (!cond) failed.push(label); }

        var expected = [
            ["STYLE_RULE", 1],
            ["IMPORT_RULE", 3],
            ["MEDIA_RULE", 4],
            ["FONT_FACE_RULE", 5],
            ["PAGE_RULE", 6],
            ["KEYFRAMES_RULE", 7],
            ["KEYFRAME_RULE", 8],
            ["NAMESPACE_RULE", 10],
            ["SUPPORTS_RULE", 12]
        ];
        for (var i = 0; i < expected.length; i++) {
            var k = expected[i][0], v = expected[i][1];
            check(CSSRule[k] === v, "ctor." + k);
            check(CSSRule.prototype[k] === v, "proto." + k);
        }

        var sheet = new CSSStyleSheet();
        var ml = sheet.media;
        check(ml instanceof MediaList, "sheet.media instanceof");
        check(sheet.media === ml, "sheet.media identity");
        check(ml.length === 0, "ml.initial-len");
        check(ml.mediaText === "", "ml.initial-text");
        check(ml.item(0) === null, "ml.item-oob");

        ml.appendMedium("screen");
        ml.appendMedium("SCREEN");
        ml.appendMedium("print");
        check(ml.length === 2, "ml.dedup-len");
        check(ml[0] === "screen", "ml[0]");
        check(ml[1] === "print", "ml[1]");
        check(ml[2] === undefined, "ml[2]");
        check(ml.item(1) === "print", "ml.item(1)");
        check(ml.item(-1) === null, "ml.item(-1)");
        check(ml.mediaText === "screen, print", "ml.mediaText");
        check(ml.toString() === "screen, print", "ml.toString");

        var iterated = [];
        for (var m of ml) iterated.push(m);
        check(iterated.join("|") === "screen|print", "ml.iterator");

        ml.deleteMedium("PRINT");
        check(ml.length === 1 && ml.mediaText === "screen", "ml.delete");

        ml.mediaText = "all, (min-width: 600px)";
        check(ml.length === 2 && ml[1] === "(min-width: 600px)", "ml.set-mediaText");

        console.log(failed.length === 0 ? "ok" : "fail:" + failed.join(","));
        "#,
    );
}

#[test]
fn css_at_rule_objects_parsing_and_mutation() {
    eval_ok(
        r#"<!doctype html><head><style>
            @namespace svg url("http://www.w3.org/2000/svg");
            @import url("theme.css") layer(base) supports(display: grid) screen, print;
            @font-face { font-family: MyFont; font-weight: 700; }
            @media screen and (min-width: 600px) { .a { color: red; } }
            @supports (display: flex) { .b { display: flex; } }
            @keyframes fade { from { opacity: 0; } to { opacity: 1; } }
            .c { color: green; }
        </style></head><body></body>"#,
        r#"
        var failed = [];
        function check(cond, label) { if (!cond) failed.push(label); }

        var sheet = document.styleSheets[0];
        var rules = sheet.cssRules;
        check(rules instanceof CSSRuleList, "rules instanceof");
        check(rules.length === 7, "rules.length=" + rules.length);

        var ns = rules[0];
        check(ns instanceof CSSNamespaceRule && ns instanceof CSSRule, "ns instanceof");
        check(ns.type === 10, "ns.type");
        check(ns.prefix === "svg", "ns.prefix");
        check(ns.namespaceURI === "http://www.w3.org/2000/svg", "ns.uri");
        check(ns.parentStyleSheet === sheet && ns.parentRule === null, "ns.parent");
        check(ns.cssText.indexOf("@namespace svg") === 0, "ns.cssText");

        var imp = rules[1];
        check(imp instanceof CSSImportRule && imp instanceof CSSRule, "imp instanceof");
        check(imp.type === 3, "imp.type");
        check(imp.href === "theme.css", "imp.href=" + imp.href);
        check(imp.layerName === "base", "imp.layerName=" + imp.layerName);
        check(imp.supportsText === "display: grid", "imp.supportsText=" + imp.supportsText);
        check(imp.styleSheet === null, "imp.styleSheet");
        check(imp.media instanceof MediaList && imp.media.length === 2, "imp.media");
        check(imp.media[0] === "screen" && imp.media[1] === "print", "imp.media-items");
        check(imp.parentStyleSheet === sheet, "imp.parent");

        var ff = rules[2];
        check(ff instanceof CSSFontFaceRule && ff instanceof CSSRule, "ff instanceof");
        check(ff.type === 5, "ff.type");
        check(ff.style instanceof CSSStyleDeclaration, "ff.style instanceof");
        check(ff.style.getPropertyValue("font-family") === "MyFont", "ff.family");
        check(ff.style.fontWeight === "700", "ff.weight");
        check(ff.cssText.indexOf("@font-face") === 0, "ff.cssText");

        var mr = rules[3];
        check(mr instanceof CSSMediaRule && mr instanceof CSSRule, "mr instanceof");
        check(mr.type === 4, "mr.type");
        check(mr.media instanceof MediaList, "mr.media instanceof");
        check(mr.conditionText === "screen and (min-width: 600px)", "mr.conditionText");
        check(mr.cssRules instanceof CSSRuleList && mr.cssRules.length === 1, "mr.cssRules");
        check(mr.cssRules[0] instanceof CSSStyleRule, "mr.child instanceof");
        check(mr.cssRules[0].parentRule === mr, "mr.child.parentRule");
        check(mr.cssRules[0].parentStyleSheet === sheet, "mr.child.parentSheet");
        var insertedIdx = mr.insertRule(".d { margin: 0; }", 1);
        check(insertedIdx === 1 && mr.cssRules.length === 2, "mr.insertRule");
        mr.deleteRule(0);
        check(mr.cssRules.length === 1 && mr.cssRules[0].selectorText === ".d", "mr.deleteRule");
        mr.media.appendMedium("tv");
        check(mr.conditionText.indexOf("tv") !== -1, "mr.media-sync");

        var sr = rules[4];
        check(sr instanceof CSSSupportsRule && sr instanceof CSSRule, "sr instanceof");
        check(sr.type === 12, "sr.type");
        check(sr.conditionText === "(display: flex)", "sr.conditionText");
        check(sr.cssRules.length === 1 && sr.cssRules[0].style.display === "flex", "sr.child");
        sr.insertRule(".e { gap: 4px; }", 0);
        check(sr.cssRules.length === 2 && sr.cssRules[0].selectorText === ".e", "sr.insertRule");
        sr.deleteRule(1);
        check(sr.cssRules.length === 1, "sr.deleteRule");

        var kfs = rules[5];
        check(kfs instanceof CSSKeyframesRule && kfs instanceof CSSRule, "kfs instanceof");
        check(kfs.type === 7, "kfs.type");
        check(kfs.name === "fade", "kfs.name");
        kfs.name = "fadeIn";
        check(kfs.name === "fadeIn", "kfs.set-name");
        check(kfs.cssRules.length === 2, "kfs.len");
        var kf0 = kfs.cssRules[0];
        check(kf0 instanceof CSSKeyframeRule && kf0 instanceof CSSRule, "kf0 instanceof");
        check(kf0.type === 8, "kf0.type");
        check(kf0.keyText === "from", "kf0.keyText");
        check(kf0.style instanceof CSSStyleDeclaration && kf0.style.opacity === "0", "kf0.style");
        check(kf0.parentRule === kfs && kf0.parentStyleSheet === sheet, "kf0.parent");
        kf0.keyText = "0%";
        check(kf0.keyText === "0%", "kf0.set-keyText");
        var found = kfs.findRule("0%");
        check(found instanceof CSSKeyframeRule && found.style.opacity === "0", "kfs.findRule-0");
        check(kfs.findRule("100%") !== null, "kfs.findRule-to-100");
        check(kfs.findRule("50%") === null, "kfs.findRule-miss");
        kfs.appendRule("50% { opacity: 0.5; }");
        check(kfs.cssRules.length === 3 && kfs.findRule("50%").style.opacity === "0.5", "kfs.appendRule");
        kfs.deleteRule("50%");
        check(kfs.cssRules.length === 2 && kfs.findRule("50%") === null, "kfs.deleteRule");

        var styleRule = rules[6];
        check(styleRule instanceof CSSStyleRule && styleRule.type === 1, "styleRule");
        check(styleRule.selectorText === ".c", "styleRule.sel");
        styleRule.selectorText = ".c2";
        check(styleRule.selectorText === ".c2", "styleRule.set-sel");
        check(styleRule.style.color === "green", "styleRule.color");
        styleRule.style.backgroundColor = "blue";
        check(styleRule.style.getPropertyValue("background-color") === "blue", "styleRule.set-style");
        check(styleRule.parentStyleSheet === sheet && styleRule.parentRule === null, "styleRule.parent");

        console.log(failed.length === 0 ? "ok" : "fail:" + failed.join(","));
        "#,
    );
}

#[test]
fn style_rule_selector_text_rejects_invalid_selectors() {
    eval_ok(
        r#"<!doctype html><head><style>.style0 { color: red; }</style></head><body></body>"#,
        r##"
        var failed = [];
        function check(cond, label) { if (!cond) failed.push(label); }

        var rule = document.styleSheets[0].cssRules[0];
        var invalid = [
            "", " ", "!!", "123", "-", "$", ":", "::", ":::",
            ".", "#", "[]", "[", "()", "(", "{}", "{",
            "div > > p", "[href foo bar]", ":not()"
        ];
        for (var i = 0; i < invalid.length; i++) {
            rule.selectorText = invalid[i];
            check(rule.selectorText === ".style0", "reject:" + JSON.stringify(invalid[i]) + " got:" + rule.selectorText);
        }

        rule.selectorText = "span > div";
        check(rule.selectorText === "span > div", "accept:span > div");

        console.log(failed.length === 0 ? "ok" : "fail:" + failed.join(","));
        "##,
    );
}

#[test]
fn media_list_methods_require_argument() {
    eval_ok(
        r#"<!doctype html><head><style></style></head><body></body>"#,
        r#"
        var failed = [];
        function check(cond, label) { if (!cond) failed.push(label); }

        var ml = document.styleSheets[0].media;
        var deleteThrew = false;
        try { ml.deleteMedium(); } catch (e) { deleteThrew = e instanceof TypeError; }
        check(deleteThrew, "deleteMedium-TypeError");

        var appendThrew = false;
        try { ml.appendMedium(); } catch (e) { appendThrew = e instanceof TypeError; }
        check(appendThrew, "appendMedium-TypeError");

        console.log(failed.length === 0 ? "ok" : "fail:" + failed.join(","));
        "#,
    );
}

#[test]
fn page_rule_sanity_check() {
    eval_ok(
        r#"<!doctype html><head><style>@page {}</style></head><body></body>"#,
        r#"
        var failed = [];
        function check(cond, label) { if (!cond) failed.push(label); }

        var rule = document.styleSheets[0].cssRules[0];
        check(!!rule, "rule-exists");
        check(CSSRule.PAGE_RULE === 6, "CSSRule.PAGE_RULE");
        check(rule.type === CSSRule.PAGE_RULE, "rule.type=" + rule.type);

        console.log(failed.length === 0 ? "ok" : "fail:" + failed.join(","));
        "#,
    );
}
