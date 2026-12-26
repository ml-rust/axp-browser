//! Table-driven reflection tests verified against headless Google Chrome 159.0.8154.107
//! at `https://example.com/dir/page.html`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use ecmar::Realm;

use crate::dom::parse_html_chunked;
use crate::js::backend::JsLimits;
use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};

const BASE_URL: &str = "https://example.com/dir/page.html";
const REL_OUT: &str = "https://example.com/other/x.png?a=1#h";
const ABS_URL: &str = "https://cdn.test/foo/bar";

fn eval_on_page(script: &str) -> String {
    let dom = parse_html_chunked("<!doctype html><html><head></head><body></body></html>");
    let state = Rc::new(RefCell::new(DomBridgeState::new(
        dom,
        JsLimits::default(),
        Some(BASE_URL.to_owned()),
        crate::js::FetchCacheMap::default(),
        HashMap::new(),
        HashMap::new(),
    )));
    let mut realm = Realm::new().unwrap();
    let vm = realm.vm_mut();
    let _window = install_dom_globals(vm, Rc::clone(&state)).unwrap();
    let val = vm.eval_source(script).unwrap();
    vm.format_value(val)
}

// tag|prop|attr|missing_is_base
const URL_ROWS: &str = "\
a|href|href|0
area|href|href|0
link|href|href|0
base|href|href|1
script|src|src|0
img|src|src|0
iframe|src|src|0
audio|src|src|0
video|src|src|0
source|src|src|0
track|src|src|0
embed|src|src|0
input|src|src|0
form|action|action|1
button|formAction|formaction|1
input|formAction|formaction|1
video|poster|poster|0
object|data|data|0
blockquote|cite|cite|0
q|cite|cite|0
ins|cite|cite|0
del|cite|cite|0";

// tag|prop|attr|init|after_true|attr_after_true|after_false|attr_after_false
const BOOL_ROWS: &str = "\
input|disabled|disabled|false|true|''|false|null
button|disabled|disabled|false|true|''|false|null
input|checked|checked|false|true|null|false|null
input|defaultChecked|checked|false|true|''|false|null
option|selected|selected|false|true|null|false|null
option|defaultSelected|selected|false|true|''|false|null
input|readOnly|readonly|false|true|''|false|null
textarea|readOnly|readonly|false|true|''|false|null
input|required|required|false|true|''|false|null
select|required|required|false|true|''|false|null
textarea|required|required|false|true|''|false|null
input|multiple|multiple|false|true|''|false|null
select|multiple|multiple|false|true|''|false|null
div|hidden|hidden|false|true|''|false|null
details|open|open|false|true|''|false|null
dialog|open|open|false|true|''|false|null
input|autofocus|autofocus|false|true|''|false|null
video|autoplay|autoplay|false|true|''|false|null
video|controls|controls|false|true|''|false|null
video|loop|loop|false|true|''|false|null
video|muted|muted|false|true|null|false|null
form|noValidate|novalidate|false|true|''|false|null
button|formNoValidate|formnovalidate|false|true|''|false|null
input|formNoValidate|formnovalidate|false|true|''|false|null
script|defer|defer|false|true|''|false|null
script|async|async|true|true|''|false|null
script|noModule|nomodule|false|true|''|false|null
ol|reversed|reversed|false|true|''|false|null
img|isMap|ismap|false|true|''|false|null
div|inert|inert|false|true|''|false|null
iframe|allowFullscreen|allowfullscreen|false|true|''|false|null";

// tag|prop|attr|raw=expected,...
const ENUM_ROWS: &str = "\
input|type|type|<missing>=text,=text,EMAIL=email,bogus=text,checkbox=checkbox
button|type|type|<missing>=submit,=submit,BUTTON=button,bogus=submit,reset=reset
form|method|method|<missing>=get,=get,POST=post,dialog=dialog,bogus=get
button|formMethod|formmethod|<missing>=,=get,POST=post,dialog=dialog,bogus=get
input|formMethod|formmethod|<missing>=,=get,POST=post,dialog=dialog,bogus=get
form|enctype|enctype|<missing>=application/x-www-form-urlencoded,=application/x-www-form-urlencoded,MULTIPART/FORM-DATA=multipart/form-data,text/plain=text/plain,bogus=application/x-www-form-urlencoded
img|loading|loading|<missing>=auto,=auto,LAZY=lazy,eager=eager,bogus=auto
img|decoding|decoding|<missing>=auto,=auto,SYNC=sync,async=async,bogus=auto
script|crossOrigin|crossorigin|<missing>=<null>,=anonymous,ANONYMOUS=anonymous,use-credentials=use-credentials,bogus=anonymous
img|crossOrigin|crossorigin|<missing>=<null>,=anonymous,ANONYMOUS=anonymous,use-credentials=use-credentials,bogus=anonymous
link|crossOrigin|crossorigin|<missing>=<null>,=anonymous,ANONYMOUS=anonymous,use-credentials=use-credentials,bogus=anonymous
div|dir|dir|<missing>=,=,RTL=rtl,auto=auto,bogus=
div|autocapitalize|autocapitalize|<missing>=,=,WORDS=words,none=none,characters=characters,bogus=sentences
ol|type|type|<missing>=,=,a=a,A=A,i=i,I=I,1=1,bogus=bogus";

// tag|prop|attr|raw=expected,...
const NUM_ROWS: &str = "\
div|tabIndex|tabindex|<missing>=-1,=-1,-5=-5,3=3,abc=-1
a|tabIndex|tabindex|<missing>=0,=0,2=2,abc=0
button|tabIndex|tabindex|<missing>=0,=0,2=2
input|tabIndex|tabindex|<missing>=0,=0,2=2
select|tabIndex|tabindex|<missing>=0,=0,2=2
textarea|tabIndex|tabindex|<missing>=0,=0,2=2
iframe|tabIndex|tabindex|<missing>=0,=0,2=2
input|maxLength|maxlength|<missing>=-1,=-1,-5=-1,10=10,abc=-1
textarea|maxLength|maxlength|<missing>=-1,=-1,-5=-1,10=10,abc=-1
input|minLength|minlength|<missing>=-1,=-1,-5=-1,3=3,abc=-1
textarea|minLength|minlength|<missing>=-1,=-1,-5=-1,3=3,abc=-1
input|size|size|<missing>=20,=20,0=20,-3=20,40=40,abc=20
textarea|rows|rows|<missing>=2,=2,0=2,-3=2,5=5,abc=2
textarea|cols|cols|<missing>=20,=20,0=20,-3=20,50=50,abc=20
td|colSpan|colspan|<missing>=1,=1,0=1,-2=1,3=3,2000=1000,abc=1
td|rowSpan|rowspan|<missing>=1,=1,0=0,-2=1,3=3,70000=65534,abc=1
ol|start|start|<missing>=1,=1,0=0,-4=-4,5=5,abc=1
img|width|width|<missing>=0,=0,-5=0,120=120,abc=0
img|height|height|<missing>=0,=0,-5=0,80=80,abc=0
canvas|width|width|<missing>=300,=300,-5=300,640=640,abc=300
canvas|height|height|<missing>=150,=150,-5=150,480=480,abc=150";

const TOKEN_ROWS: &[(&str, &str, &str)] = &[
    ("div", "classList", "class"),
    ("a", "relList", "rel"),
    ("link", "relList", "rel"),
    ("iframe", "sandbox", "sandbox"),
    ("output", "htmlFor", "for"),
];

#[test]
fn reflected_attributes_match_chrome_table() {
    let mut js = String::from(
        "var fails = [];\nfunction eq(l, g, w) { if (g !== w) fails.push(l + ': got=' + JSON.stringify(g) + ' want=' + JSON.stringify(w)); }\n",
    );
    for line in URL_ROWS.lines() {
        let p: Vec<&str> = line.split('|').collect();
        let (tag, prop, attr, miss_base) = (p[0], p[1], p[2], p[3] == "1");
        let missing = if miss_base { BASE_URL } else { "" };
        js.push_str(&format!(
            "(function(){{ var a=document.createElement('{tag}'); eq('{tag}.{prop}[missing]', a.{prop}, '{missing}'); eq('{tag}.{attr}[missingAttr]', a.getAttribute('{attr}'), null); var b=document.createElement('{tag}'); b.setAttribute('{attr}',''); eq('{tag}.{prop}[empty]', b.{prop}, '{BASE_URL}'); eq('{tag}.{attr}[emptyAttr]', b.getAttribute('{attr}'), ''); var c=document.createElement('{tag}'); c.setAttribute('{attr}','../other/x.png?a=1#h'); eq('{tag}.{prop}[rel]', c.{prop}, '{REL_OUT}'); eq('{tag}.{attr}[relAttr]', c.getAttribute('{attr}'), '../other/x.png?a=1#h'); var d=document.createElement('{tag}'); d.setAttribute('{attr}','{ABS_URL}'); eq('{tag}.{prop}[abs]', d.{prop}, '{ABS_URL}'); }})();\n"
        ));
    }
    for line in BOOL_ROWS.lines() {
        let p: Vec<&str> = line.split('|').collect();
        let (tag, prop, attr, init, t, at, f, af) =
            (p[0], p[1], p[2], p[3], p[4], p[5], p[6], p[7]);
        js.push_str(&format!(
            "(function(){{ var e=document.createElement('{tag}'); eq('{tag}.{prop}[init]', e.{prop}, {init}); e.{prop}=true; eq('{tag}.{prop}[true]', e.{prop}, {t}); eq('{tag}.{attr}[afterTrue]', e.getAttribute('{attr}'), {at}); e.{prop}=false; eq('{tag}.{prop}[false]', e.{prop}, {f}); eq('{tag}.{attr}[afterFalse]', e.getAttribute('{attr}'), {af}); }})();\n"
        ));
    }
    for line in ENUM_ROWS.lines() {
        let p: Vec<&str> = line.split('|').collect();
        let (tag, prop, attr, cases) = (p[0], p[1], p[2], p[3]);
        for pair in cases.split(',') {
            let (raw, want) = pair.split_once('=').unwrap();
            let setup = if raw == "<missing>" {
                String::new()
            } else {
                format!("e.setAttribute('{attr}','{raw}');")
            };
            let want_js = if want == "<null>" {
                "null".to_owned()
            } else {
                format!("'{want}'")
            };
            js.push_str(&format!(
                "(function(){{ var e=document.createElement('{tag}'); {setup} eq('{tag}.{prop}[{raw}]', e.{prop}, {want_js}); }})();\n"
            ));
        }
    }
    for line in NUM_ROWS.lines() {
        let p: Vec<&str> = line.split('|').collect();
        let (tag, prop, attr, cases) = (p[0], p[1], p[2], p[3]);
        for pair in cases.split(',') {
            let (raw, want) = pair.split_once('=').unwrap();
            let setup = if raw == "<missing>" {
                String::new()
            } else {
                format!("e.setAttribute('{attr}','{raw}');")
            };
            js.push_str(&format!(
                "(function(){{ var e=document.createElement('{tag}'); {setup} eq('{tag}.{prop}[{raw}]', e.{prop}, {want}); }})();\n"
            ));
        }
    }
    for (tag, prop, attr) in TOKEN_ROWS {
        js.push_str(&format!(
            "(function(){{ var e=document.createElement('{tag}'); var tl=e.{prop}; eq('{tag}.{prop}[isObj]', typeof tl === 'object' && tl !== null, true); eq('{tag}.{prop}[initVal]', tl.value, ''); eq('{tag}.{prop}[initLen]', tl.length, 0); tl.add('alpha','beta'); eq('{tag}.{prop}[addAttr]', e.getAttribute('{attr}'), 'alpha beta'); eq('{tag}.{prop}[addVal]', tl.value, 'alpha beta'); eq('{tag}.{prop}[addLen]', tl.length, 2); tl.remove('alpha'); eq('{tag}.{prop}[remAttr]', e.getAttribute('{attr}'), 'beta'); eq('{tag}.{prop}[hasBeta]', tl.contains('beta'), true); }})();\n"
        ));
    }
    js.push_str("fails.join('\\n');");

    let mismatches = eval_on_page(&js);
    assert!(
        mismatches.is_empty(),
        "Reflected attribute mismatches vs Chrome 159.0.8154.107:\n{mismatches}"
    );
}

#[test]
fn non_matching_elements_preserve_expando_for_reflected_prop_names() {
    let out = eval_on_page(
        r#"
        var div = document.createElement('div');
        div.label = function(key) { return 'lbl:' + key; };
        div.rows = 7;
        div.download = 'keep-me';

        var opt = document.createElement('option');
        opt.label = 'Option Label';

        [
            typeof div.label,
            div.label('feedback'),
            div.getAttribute('label'),
            String(div.rows),
            div.getAttribute('rows'),
            div.download,
            div.getAttribute('download'),
            opt.label,
            opt.getAttribute('label'),
        ].join('|');
        "#,
    );
    assert_eq!(
        out,
        "function|lbl:feedback||7||keep-me||Option Label|Option Label"
    );
}
