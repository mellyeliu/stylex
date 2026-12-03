//! The Flow converter (`stylex_flow_oxc`, through `flow_converter`) builds
//! exactly the program oxc parses from the rewritten Flow text. Each case is
//! converted and compared with oxc's parse, node for node (node ids aside).

use oxc_allocator::Allocator;
use oxc_syntax::node::NodeId;
use stylex_frontend_oxc::{Dialect, SourceType, flow_converter, parse_program};

/// Pretty Debug text with node ids dropped (they only have to be unique).
fn normalize(text: &str) -> String {
  let mut out = String::with_capacity(text.len());
  let mut lines = text.lines();
  while let Some(line) = lines.next() {
    if line.trim_start() == "node_id: Cell {" {
      lines.next();
      lines.next();
      continue;
    }
    out.push_str(line);
    out.push('\n');
  }
  out
}

/// The converted program and oxc's, or why the converter refused.
fn compare(source: &str, source_type: SourceType) -> Result<(String, String), &'static str> {
  let (a, b) = (Allocator::default(), Allocator::default());
  let (parsed, converted, _) = flow_converter::differential(&a, &b, source, source_type)
    .unwrap_or_else(|e| panic!("Flow rejects {source:?}: {}", e.message()));
  let mut converted = converted?;
  assert!(
    parsed.diagnostics.is_empty(),
    "oxc rejects the rewritten text: {:?}",
    parsed.diagnostics
  );
  let mut parsed = parsed.program;
  let comments = |p: &oxc_ast::ast::Program<'_>| {
    p.comments
      .iter()
      .map(|c| (c.span, c.kind))
      .collect::<Vec<_>>()
  };
  assert_eq!(comments(&parsed), comments(&converted), "comments");
  parsed.comments.clear();
  converted.comments.clear();
  check_node_ids(&format!("{converted:?}"));
  Ok((
    normalize(&format!("{parsed:#?}")),
    normalize(&format!("{converted:#?}")),
  ))
}

/// Node ids are not compared, but must be unique, set, and below the
/// transform's tag range (`StyleXTransform::is_tag`).
fn check_node_ids(debug: &str) {
  let mut seen = std::collections::HashSet::new();
  for part in debug.split("NodeId(").skip(1) {
    let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
    let id: usize = digits.parse().expect("a node id");
    assert!(id != 0, "a node without an id");
    assert!(
      id <= NodeId::MAX_INDEX - (1 << 24),
      "node id {id} in the tag range"
    );
    assert!(seen.insert(id), "node id {id} twice");
  }
  assert!(!seen.is_empty());
}

#[track_caller]
fn converts(source: &str) {
  converts_as(source, SourceType::Module);
}

#[track_caller]
fn converts_as(source: &str, source_type: SourceType) {
  // On a large stack, as the compiler parses.
  let source = source.to_owned();
  let result = std::thread::Builder::new()
    .stack_size(256 << 20)
    .spawn(move || compare(&source, source_type).map_err(|why| (why, source)))
    .unwrap()
    .join()
    .unwrap();
  match result {
    Ok((parsed, converted)) => pretty_assertions::assert_eq!(parsed, converted),
    Err((why, source)) => panic!("not converted ({why}): {source}"),
  }
}

#[track_caller]
fn refused(source: &str, reason: &str) {
  refused_as(source, SourceType::Module, reason);
}

#[track_caller]
fn refused_as(source: &str, source_type: SourceType, reason: &str) {
  let source = source.to_owned();
  let result = std::thread::Builder::new()
    .stack_size(256 << 20)
    .spawn(move || compare(&source, source_type).err())
    .unwrap()
    .join()
    .unwrap();
  assert_eq!(result, Some(reason));
}

#[test]
fn statements_and_expressions() {
  converts("var a = 1, b; let c; const d = a + b * 2 - (c ?? 3);");
  converts("if (a) b(); else if (c) { d(); } else e;");
  converts(
    "for (let i = 0; i < n; i++) {} for (const k in o) {} for (const [a, b] of c) {} for (;;) break;",
  );
  converts("async function f() { for await (const x of y) {} }");
  converts("while (x) { continue; } do { y(); } while (z); label: for (;;) { break label; }");
  converts("switch (x) { case 1: a(); break; case (2): default: b(); }");
  converts("try { a(); } catch (e) { b(e); } finally { c(); } try {} catch {}");
  converts("throw new Error('x'); debugger; ;;");
  converts(
    "a = b; a += 1; a ||= b; a &&= c; a ??= d; a **= 2; [a, b] = [b, a]; ({a, b: c = 1, ...d} = e);",
  );
  converts("x++; --y; !a; ~b; -c; +d; typeof e; void 0; delete f.g;");
  converts("a ? b : c; a, b, c; (a, b); ((a)); (function () {})(); (() => 1)();");
  converts(
    "new A; new A(); new A(b, ...c); new (a.b)(); function nt() { new.target; } import.meta; import('x');",
  );
  converts(
    "a.b.c; a[b]; a?.b; a?.[b]; a?.(b); a?.b.c(d)?.[e]; (a?.b).c; super_.x; class P { #x; m() { this.#x; this?.#x; } }",
  );
  converts("function* g() { yield; yield 1; yield* h(); } async () => { await x; };");
  converts("`a${b}c${`d${e}`}f`; tag`x${y}z`; String.raw`\\n`;");
  converts("/a\\/b[/]/gimsuy; /x/d; 0x1F; 0o17; 0b101; 017; 08; 1_000; 1e3; 1.5e-3; .5; 10n;");
  converts("'a\\'b'; \"c\\\"d\"; '\\u0041\\x41\\101'; 'line\\\ncontinued';");
}

#[test]
fn functions_classes_and_patterns() {
  converts(
    "function f(a, b = 1, {c, d: [e] = []} = {}, ...rest) { return a; } function g() { 'use strict'; 'second'; }",
  );
  converts(
    "const g = async function* named() {}; const h = (a, b) => a + b; const i = async x => x; const j = async (x) => { return x; };",
  );
  converts(
    "class A extends B { static x = 1; #y; y = 2; static #z() {} constructor() { super(); } get v() { return 1; } set v(x) {} static { init(); } async *m() {} [k]() {} 'str'() {} 1() {} }",
  );
  converts("const C = class {}; const D = class Named extends (E) {};");
  converts(
    "class Q { async #m() {} get #g() { return 1; } static async *#h() {} #f = 1; m() { return this.#f; } }",
  );
  converts("const {a = 1, b: {c}, ...d} = e; const [f, , g = 2, ...h] = i;");
  converts(
    "const o = {a, b: 1, [c]: 2, d() {}, get e() { return 1; }, set e(v) {}, async f() {}, *g() {}, ...h, 'i': 3, 4: 5};",
  );
}

#[test]
fn jsx() {
  converts(
    "<div className=\"a\" {...props} data-x='y' on={x}>text &amp; &nbsp; more {value} {/* c */}<br /></div>;",
  );
  converts("<Foo.Bar.Baz a:b=\"c\"><this.X /><a-b /><_x /><$y /></Foo.Bar.Baz>;");
  converts("<><A />{[1, 2]}{...children}</>;");
  converts("<div>a > b</div>;");
}

#[test]
fn modules() {
  converts(
    "import a from 'a'; import * as b from 'b'; import {c, d as e} from 'c'; import i, {j} from 'd'; import 'e';",
  );
  converts(
    "export const a = 1; export function b() {} export class C {} export {a as d, f as g}; export * from 'x'; export * as ns from 'y'; export {e} from 'z';",
  );
  converts("export default function () {}");
  converts("export default class {}");
  converts("export default (a, b) => a;");
  converts("export default 1 + 2;");
}

#[test]
fn flow_types_are_dropped() {
  converts(
    "// @flow\nconst a: number = 1; let b: ?string; function f(x: number, y?: string, ...z: Array<T>): boolean %checks { return !!x; }",
  );
  converts(
    "type T = {a: number}; opaque type O = string; export type U = T; export opaque type V: string = string; interface I { m(): void } export interface J {}",
  );
  converts(
    "declare var x: number; declare function f(): void; declare class C {} declare module 'm' {} declare export var y: T; declare module.exports: T; declare type D = 1; declare opaque type E;",
  );
  converts(
    "const g = <T>(x: T): T => x; function h<T: {}>(x: T) {} class K<T> extends L<T> implements I { +p: T; -q: T; r?: T; declare s: T; static t: T = 1; u(): void {} }",
  );
  converts("f<T>(x); f<A, B>(x).y; new C<T>(); new C<T>; tag<T>`x`; <C<T> />;");
  converts(
    "(x: any); ((x: any): T); x as T; x as const; x as any as T; (x: T).y; const a = (b: any);",
  );
  converts(
    "function m(this: Window, a: number) {} const {a}: T = b; const [c]: T = d; function n(a?: T, {b}: U = {}) {}",
  );
  converts("try {} catch (e: mixed) {}");
  converts("'use strict';\ntype A = 1;\n'not a directive';");
  converts("a\ntype T = 1;\n(b)");
}

#[test]
fn type_only_imports() {
  converts(
    "import type {A} from 'a'; import typeof B from 'b'; import {type C, typeof D, E} from 'c'; import type F, {G} from 'f';",
  );
  converts_as(
    "export type {A} from 'a'; const x = 1;",
    SourceType::Unambiguous,
  );
}

#[test]
fn hooks() {
  converts("hook useValue(x: number): number { return x; }\nconst y = 1;");
  converts("export hook useA() {}\nexport default hook useB() {}");
}

#[test]
fn components() {
  converts(
    "component Button(label: string, 'aria-label' as ariaLabel: string, onClick as handle = noop, ...rest: Props) renders Foo { return <button />; }",
  );
  converts(
    "export component A() { return null; }\nexport default component B<T>(x: T) { return null; }",
  );
  converts("declare component C(); declare export component D();");
}

#[test]
fn enums() {
  converts(
    "enum A {X, Y}\nenum B {X = 'x', Y = 'y'}\nenum C of number {X = 1, Y = 2,}\nenum D {}\nenum E{}\nenum F of boolean {T = true, F = false}\nenum G {X, ...}\nexport enum H {Z}",
  );
}

#[test]
fn match_expressions_and_statements() {
  converts(
    "const a = match (x) { 1 => 'one', 'two' | 'deux' => 2, {k: const v} if (v) => v, [const h, ...] => h, _ => null };",
  );
  converts("function f(x) { match (x) { 1 => { return 1; } _ => { g(); } } }");
  converts("async function f(x) { match (x) { 1 => { await g(); } _ => {} } }");
}

#[test]
fn strings_with_surrogates() {
  converts("const a = '\\uD800\\uDC00'; const b = '\\uD83D'; const c = `\\uDC00`;");
}

#[test]
fn trivia_and_layout() {
  converts("\u{FEFF}// lead\n/* block */ const a /* in */ = /* mid */ 1; // end");
  converts("#!/usr/bin/env node\nconst a = 1;");
  converts("const a = 1;\r\nconst b: number = 2;\r\n");
  converts("const a\u{2028}= 1;\u{00A0}const b = '\u{2028}';");
  refused(
    "const \\u0061b = 1; const c = a\\u{62};",
    "escaped identifier",
  );
  converts("const f = (x: number /* c */): string /* d */ => String(x);");
}

#[test]
fn annotation_comments_fall_back() {
  refused("const a = /* @__PURE__ */ f();", "annotation comments");
}

#[test]
fn semicolons_left_by_blanked_statements() {
  // oxc reads such a `;` as the end of the statement before it.
  for source in [
    "a = b\ntype T = 1\n(c)",
    "if (a) b\ntype T = 1\n[c]",
    "do {} while (x)\ntype T = 1\n(y)",
    "export default a\ntype T = 1\n(b)",
    "label: a\ntype T = 1\n(b)",
    "for (;;) a\ntype T = 1\n(b)",
    "function f() { return a\ntype T = 1\n(b) }",
    "'use strict'\ntype A = 1\n'x'",
    "function f() { 'a'\ntype A = 1\n'b' }",
    "let a = b\nopaque type T = 1\n`x`",
    "throw a\ntype T = 1\n+b",
    "a\ndeclare var x: T\n/re/g",
    "import a from 'a'\ntype T = 1\n(b)",
    "export {a}\ntype T = 1\n(b);var a",
    "class A { x = foo\n declare y: T;\n [z] = 1 }",
    "class A { x = foo\n static +y: T\n *g() {} }",
    "x as T\n(y)",
    "(x: T)\n(y)",
  ] {
    converts(source);
  }
}

#[test]
fn decorators() {
  converts("@dec class A {}");
  converts("export @dec class A {}");
  converts("@dec export class A {}");
  converts("class A { @dec m() {} @dec x = 1; }");
}

#[test]
fn what_oxc_refuses_by_context_falls_back() {
  // oxc's parser refuses these and Flow's does not; the converter cannot see
  // oxc's errors, so it leaves such files to oxc.
  refused("var await = 1;", "await as an identifier");
  refused("class A { static { await; } }", "await as an identifier");
  refused("({...{a}} = c);", "object rest pattern");
  refused("() => new.target", "new.target outside a function");
  refused("`\\07`", "template escapes");
  refused("/a/gg", "regular expression flags");
  refused("/a/uv", "regular expression flags");
  refused("([a]) = 1", "parenthesized assignment target");
  refused("({a}) = 1", "parenthesized assignment target");
  refused("[(a = 1)] = 1", "parenthesized assignment target");
  refused("<a>{a, b}</a>;", "comma expression in JSX");
  refused("x = <a.b-c />;", "hyphen in a JSX member name");
  // The `match` sub-parse cannot tell how a script reads `await` around it.
  refused_as(
    "function f(x) { match (x) { _ => { await(g()); } } }",
    SourceType::Script,
    "await in a match outside a module",
  );
}

#[test]
fn review_cases() {
  // Class field initializers and static blocks are a context of their own.
  refused(
    "function f() { class C { static { return; } } }",
    "return in a class static block",
  );
  refused(
    "function* f() { class C { static { yield x; } } }",
    "yield in a class initializer",
  );
  refused(
    "function* f() { class C { x = yield; } }",
    "yield in a class initializer",
  );
  refused(
    "async function f() { class C { x = await x; } }",
    "await in a class initializer",
  );
  converts("async function f() { class C { x = async () => await y; m() { return 1; } } }");
  refused("const {...{a}}: T = x;", "object rest pattern");
  refused("function f({...[a]}) {}", "object rest pattern");
  refused("class C { constructor() { new super(); } }", "new super()");
  converts("class C extends D { constructor() { super(); new super.x(); } }");
  refused(
    "@a export @b class C {}",
    "decorators before and after export",
  );
  refused(
    "@a export default @b class C {}",
    "decorators before and after export",
  );
  converts("@a export class C {}");
  converts("export @b class C {}");
  // Enums end where the declaration the rewrite makes ends.
  refused("enum E {} const a = 1;", "enum followed by this");
  refused("enum E{}\n(x);", "enum followed by this");
  converts("enum E {A}\n[x];");
  converts("enum E {};");
  converts("export enum E {};\nx;");
  converts("enum E {}\nconst a = 1;");
  converts("enum E { A = -1, B = - 2, C = -1.5e3 }");
  // A `;` written after a cast ends the statement, not the node before it.
  converts("let x = a as T\n(b);");
  converts("export const x = a as T\n(b);");
  converts("x = a as T\n(b);");
  converts("let f = () => a as T\n(b);");
  converts("let x = y as T\n(z), w = 1;");
  converts("export const a = b\ntype T = 1\n(c);");
  // A target's parentheses are in the spans around it.
  converts("type T = 1;\n(a)++; ((a))--; ++(a); (a.b)++;");
  converts("type T = 1;\n({a: (b)} = x); ([...(a)] = x); ({...(a.b)} = x);");
  converts("type T = 1;\n[(a) = 1] = x; ({a: (b) = 1} = x);");
  converts("type T = 1;\nimport.defer('x'); import.defer(('x')); import(('x'));");
  converts("let x: T = 1.0e0 + 1.e2 + .1e2 + 0.0e0 + 3.0000e3 + 1e2 + 15e-1;");
}

#[test]
fn review_cases_2() {
  // A `match` sub-parse cannot see a class initializer's context.
  refused(
    "function f() { class C { static { match (x) { _ => { return; } } } } }",
    "match in a class initializer",
  );
  refused(
    "async function f() { class C { static { match (x) { _ => { await g(); } } } } }",
    "match in a class initializer",
  );
  refused(
    "function* f() { match (x) { _ => { yield 1; } } }",
    "match out of its context",
  );
  // A body that took a written `;` ends its compound statements.
  converts("if (c) a as T\n(b);");
  converts("if (c) {} else a as T\n(b);");
  converts("while (c) a as T\n(b);");
  converts("for (;;) a as T\n(b);");
  converts("for (x in y) a as T\n(b);");
  converts("for (x of y) a as T\n(b);");
  converts("l: a as T\n(b);");
  converts("if (c) if (d) a as T\n(b);");
  converts("if (c) a as T\r\n(b);");
  converts("if (c) a as T /* x\n */ (b);");
  // `export` in a comment is not the keyword.
  converts("type T = 1;\n@a /* export */ class C {}");
  converts("type T = 1;\n@a // export\nclass C {}");
  converts("@a(\"export\") export class C {}");
  converts("export @a(\"export\") class C {}");
}

#[test]
fn review_cases_3() {
  // oxc reads a string's spelling (a raw line break is an error).
  refused("const x: string = 'a\rb';", "string escapes");
  refused("const x: string = \"a\rb\";", "string escapes");
  refused("const o = {'a\rb': 1};", "string escapes");
  refused("import x from 'a\rb';", "string escapes");
  converts("const x: string = 'a\\\r\nb' + 'c\\nd' + '\\u{1F600}' + '\\x41';");
  // Outside a module, a `match` with `await` is left to oxc.
  refused_as(
    "async function f() { match (x) { _ => { await(x); } } }",
    SourceType::Script,
    "await in a match outside a module",
  );
  refused_as(
    "export const a = 1; async function f() { match (x) { _ => { await (x: T); } } }",
    SourceType::Unambiguous,
    "await in a match outside a module",
  );
  refused_as(
    "class C { static { match (x) { _ => { await; } } } }",
    SourceType::Script,
    "await in a match outside a module",
  );
  converts("async function f() { match (x) { _ => { await g(); } } }");
}

#[test]
fn review_cases_4() {
  // Numbers are read as oxc reads them (value bits and spelling).
  converts("const x: number = 0x10000000000000801 + 0b101 + 0o17 + 1_000 + 0.1 + 1e21 + .5 + 5.;");
  converts("const o = {0x10000000000000801: 1}; enum E { A = -0x10000000000000801 }");
  refused("const x: number = 1e1_;", "number spelling");
  refused("const x: number = 1e+1_;", "number spelling");
  refused("const x = 1_0n;", "bigint separators");
  // A field ends where oxc ends it.
  refused("class C { x: T y }", "class field boundary");
  refused("class C { x: number = 0_1; }", "number spelling");
  converts("class C { x: T\n y; z = 1\n w }");
  // Escaped names: left to oxc.
  refused("const x: T = <\\u0074his />;", "escaped JSX name");
  refused("const x: T = <A \\u0074his=\"b\" />;", "escaped JSX name");
  refused("var \\u0061 = 1;", "escaped identifier");
  // Flow drops a static block's decorators; oxc refuses them.
  refused("class C { @dec static {} }", "decorated static block");
  converts("class C { m() {} static {} }");
}

#[test]
fn review_cases_5() {
  // A field named like a modifier takes the next member once its
  // annotation is blanked (`static: T\nx: T;` reads `static   \nx   ;`).
  refused(
    "class C {\n  static: T\n  x: T;\n}",
    "class field named like a modifier",
  );
  refused(
    "class C {\n  get: T\n  x: T;\n}",
    "class field named like a modifier",
  );
  refused(
    "class C { set: T\n declare y: T;\n m() {} }",
    "class field named like a modifier",
  );
  converts("class C {\n  static: T;\n  get: T;\n  x: T;\n}");
  // A `new` with no argument list ends where the rewritten text ends it.
  refused("new F<T>.x;", "new without arguments followed by this");
  refused("new F<T>[x];", "new without arguments followed by this");
  refused("new F<T>`x`;", "new without arguments followed by this");
  refused("new f<T><U>(x);", "new without arguments followed by this");
  refused("new F<T>?.x;", "new without arguments followed by this");
  refused("function f(): T { new F`x`?.y; }", "optional chain in new");
  converts("new F<T>(); new F<T>; (new F<T>).x; new F<T>() ? a : b; new F ?.5 : 1;");
}

#[test]
fn review_cases_6() {
  // Blanking a cast between operators regroups them.
  refused(
    "const x: number = 1 + 2 as number * 3;",
    "cast regrouped by blanking",
  );
  refused(
    "const x: number = 2 ** 3 as number ** 2;",
    "cast regrouped by blanking",
  );
  refused(
    "const x = (a, b) => 1 + 2 as const ** 2;",
    "cast regrouped by blanking",
  );
  converts("const x: number = (1 + 2 as number) * 3;");
  converts("const x: number = (1 + 2) as number * 3;");
  converts("const x: number = f() as number * 3;");
  converts("const x = a + b as T; const y = a ? b as T : c as U;");
  // Names a type import may use but a value import may not.
  refused(
    "import type {x as this} from 'm';",
    "reserved word as an identifier",
  );
  refused(
    "import typeof {x as this} from 'm';",
    "reserved word as an identifier",
  );
  // A comma after a rest parameter.
  refused("component C(...x,) {}", "comma after a rest parameter");
  refused(
    "export component C(...{a}: P,) {}",
    "comma after a rest parameter",
  );
  // No line break after `async` once type parameters are blanked.
  refused("const f = async<T>\n(x) => x;", "line break after async");
  refused(
    "const f = async<T> /*\n*/ (x) => x;",
    "line break after async",
  );
  converts("const f = async<T>(x) => x; const g = async <T>(\nx) => x;");
}

/// Tests that switch the converter (`flow_converter::force` is process-wide)
/// run one at a time.
static FORCE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Invalid input fails on every read, with the converter on and off, in
/// every source type.
#[track_caller]
fn rejected(source: &str) {
  let _serial = FORCE
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner);
  let source = source.to_owned();
  let failures = std::thread::Builder::new()
    .stack_size(256 << 20)
    .spawn(move || {
      let mut failures = Vec::new();
      for source_type in [
        SourceType::Module,
        SourceType::Script,
        SourceType::Unambiguous,
      ] {
        for (on, read) in [(true, 1), (true, 2), (false, 1)] {
          // `force` also forgets the text read last: a first read. A second
          // read finds the text and goes through oxc.
          if read == 1 {
            flow_converter::force(on);
          }
          let ok =
            parse_program(&Allocator::default(), &source, Dialect::Flow, source_type).is_ok();
          if ok {
            failures.push(format!(
              "{source:?} accepted ({source_type:?}, converter {on}, read {read})"
            ));
          }
        }
      }
      flow_converter::force(true);
      failures
    })
    .unwrap()
    .join()
    .unwrap();
  assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn review_cases_7() {
  refused("a?.b<T>``;", "tagged template in an optional chain");
  converts("(a?.b)<T>``;");
  refused("<\\u0074his.X/>;", "escaped JSX name");
  refused("<a\\u002db.X/>;", "escaped JSX name");
  for source in [
    "a?.b<T>``;",
    "<\\u0074his.X/>;",
    "class C { x: T y }",
    "new F<T>?.x;",
    "const x: string = 'a\rb';",
    "component C(...x,) {}",
    "class C { @dec static {} }",
    "const {...{a}}: T = x;",
  ] {
    rejected(source);
  }
}

/// Escapes decoded without a sub-parse must equal oxc's reading, in strings
/// and in templates (tagged or not, in any quasi); the rest are read by oxc.
#[test]
fn escape_matrix() {
  let decoded = [
    "\\n",
    "\\t",
    "\\r",
    "\\b",
    "\\f",
    "\\v",
    "\\0",
    "\\x41",
    "\\x7f",
    "\\xff",
    "\\u0041",
    "\\u00e9",
    "\\uFFFF",
    "\\u{41}",
    "\\u{1F600}",
    "\\u{10FFFF}",
    "\\u{0041}",
    "\\'",
    "\\\"",
    "\\\\",
    "\\q",
    "\\ ",
    "\\\n",
    "\\\r\n",
    "\\\u{2028}",
    "\\\u{2029}",
    "\\$",
    "\\`",
    "\u{2028}",
  ];
  for escape in decoded {
    converts(&format!("const a: T = 'x{escape}y';"));
    converts(&format!("const b: T = `x{escape}y${{a}}{escape}z`;"));
    converts(&format!("const c: T = tag`x{escape}y${{a}}{escape}`;"));
  }
  // Left to oxc's own reading (surrogates, legacy forms, bad escapes):
  // still converted when oxc accepts them.
  for escape in ["\\uD83D", "\\uD83D\\uDE00", "\\u{D800}"] {
    converts(&format!("const a: T = 'x{escape}y';"));
    converts(&format!("const c: T = tag`x{escape}y`;"));
  }
}

/// A file the converter refuses is refused on every read (the second read
/// of a text goes through oxc).
#[test]
fn verdict_does_not_depend_on_the_cache() {
  let _serial = FORCE
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner);
  std::thread::Builder::new()
    .stack_size(256 << 20)
    .spawn(|| {
      flow_converter::force(true);
      for source in [
        "const {...{a}}: T = x;",
        "enum E {} x;",
        "let x: T = 1;",
        "function f() { class C { static { match (x) { _ => { return; } } } } }",
        "const x: string = 'a\rb';",
      ] {
        let first = parse_program(
          &Allocator::default(),
          source,
          Dialect::Flow,
          SourceType::Module,
        )
        .is_ok();
        let second = parse_program(
          &Allocator::default(),
          source,
          Dialect::Flow,
          SourceType::Module,
        )
        .is_ok();
        assert_eq!(first, second, "{source:?}");
      }
    })
    .unwrap()
    .join()
    .unwrap();
}

#[test]
fn scripts() {
  converts_as("var a = 1; function f() { return a; }", SourceType::Script);
  refused_as(
    "export const x = 1;",
    SourceType::Script,
    "module syntax in a script",
  );
  refused_as(
    "x = 1 <!-- y",
    SourceType::Script,
    "HTML-like comments in a script",
  );
  refused_as(
    "x = 1 <!-- y",
    SourceType::Unambiguous,
    "HTML-like comments in a script",
  );
}

/// A file starting with a `@flow` comment is parsed once with the pragma
/// spelled otherwise; the result is the one oxc's error-then-reparse gives.
#[test]
fn leading_flow_pragma_shortcut() {
  use oxc_span::SourceType as Oxc;
  let sources = [
    "// @flow\nconst a = 1;",
    "/* @flow */ const a = 1;",
    "/**\n * @flow strict\n */\nconst a: T = 1;",
    "// @flow\nconst a = ;",
    "\u{FEFF}// @flow\nlet x = 1;",
    "#!/usr/bin/env node\n// @flow\nlet x = 1;",
    "#!/usr/bin/env node\n// @flow\nlet x = ;",
    "  \n\t// @flow @flow\nx;",
    "// @flow\nclass C { declare x = 1; }",
    "// @flow\n<a>></a>;",
    "// @flow\nexport default 1; export default 2;",
    "// not the pragma\n// @flow\nlet x = ;",
    "x; // @flow\nlet y = ;",
    "/* @flow",
    "// @flow\n/* unterminated",
    "// @flow\n'\\u{110000}';",
  ];
  for source in sources {
    for source_type in [
      Oxc::mjs().with_jsx(true),
      Oxc::cjs().with_jsx(true),
      Oxc::unambiguous().with_jsx(true),
      Oxc::mjs(),
    ] {
      let [with, without] = stylex_frontend_oxc::testing::pragma_shortcut(source, source_type);
      assert!(
        with == without,
        "{source:?} ({source_type:?})\n{with}\n---\n{without}"
      );
    }
  }
}
