//! The Flow converter (`stylex_flow_oxc`, through `flow_converter`) builds
//! exactly the program oxc parses from the rewritten Flow text. Each case is
//! converted and compared with oxc's parse, node for node (node ids aside).

use oxc_allocator::Allocator;
use stylex_frontend_oxc::{SourceType, flow_converter};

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
  Ok((
    normalize(&format!("{parsed:#?}")),
    normalize(&format!("{converted:#?}")),
  ))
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
  converts(
    "/a\\/b[/]/gimsuy; /x/d; 0x1F; 0o17; 0b101; 017; 08; 1_000; 1e3; 1.5e-3; .5; 10n; 1_0n;",
  );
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
  converts("const \\u0061b = 1; const c = a\\u{62};");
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
  // Script code reads `await` as a name outside async functions, in the
  // `match` sub-parse too.
  converts_as(
    "function f(x) { match (x) { _ => { await(g()); } } }",
    SourceType::Script,
  );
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
