//! `match`: the rewrite turns it into JavaScript (arrays of arrows for
//! expressions, blocks for statements; see `stylex_frontend_oxc::flow`). That
//! JavaScript is parsed with oxc, alone: a copy of the text with everything
//! but the outermost `match` ranges blanked, so the nodes come out at their
//! offsets. Each expression is parenthesized there to read as one, and the
//! parentheses are dropped again.
//!
//! What reads differently out of its context is refused: oxc's errors (a
//! `break` without its loop, `super`, `yield`), `return` outside a function,
//! and `await` outside an async function.

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_span::GetSpan;

use crate::{R, unsupported};

/// A parsed `match`: an expression or a statement.
pub(crate) enum Parsed<'a> {
  Expression(Expression<'a>),
  Statement(Statement<'a>),
}

/// The outermost of `ranges` (text offsets: start, end, statement).
fn outermost(mut ranges: Vec<(u32, u32, bool)>) -> Vec<(u32, u32, bool)> {
  ranges.sort_by_key(|&(start, end, _)| (start, std::cmp::Reverse(end)));
  let mut out: Vec<(u32, u32, bool)> = Vec::new();
  for range in ranges {
    if out.last().is_some_and(|last| range.0 < last.1) {
      continue;
    }
    out.push(range);
  }
  out
}

/// Parses the outermost `match` ranges of `text` (start, end, statement)
/// into `allocator`. Returns them keyed by start, and how many node ids the
/// parse used.
pub(crate) fn parse<'a>(
  allocator: &'a Allocator,
  text: &str,
  ranges: Vec<(u32, u32, bool)>,
  source_type: oxc_span::SourceType,
) -> R<Vec<(u32, u32, Option<Parsed<'a>>)>> {
  let ranges = outermost(ranges);
  let mut copy = vec![b' '; text.len() + 1];
  for (index, &(start, end, statement)) in ranges.iter().enumerate() {
    let (s, e) = (start as usize, end as usize);
    copy[s..e].copy_from_slice(&text.as_bytes()[s..e]);
    if statement {
      continue;
    }
    // `(` before, `);` after, in the blank between ranges.
    let next_start = ranges.get(index + 1).map_or(copy.len(), |r| r.0 as usize);
    let previous_end = index.checked_sub(1).map_or(0, |i| ranges[i].1 as usize);
    if s == 0 || s - 1 < previous_end || e + 2 > next_start.min(copy.len()) {
      return unsupported("match without room around it", start);
    }
    copy[s - 1] = b'(';
    copy[e] = b')';
    if e + 1 < copy.len() {
      copy[e + 1] = b';';
    }
  }
  let Ok(copy) = String::from_utf8(copy) else {
    return unsupported("match text", 0);
  };
  let copy: &'a str = allocator.alloc_str(&copy);
  // `return` reads the same in a function; one in a top-level `match` is
  // refused when the converter reaches it (`Cx::take_match`).
  let options = oxc_parser::ParseOptions {
    preserve_parens: true,
    enable_ident_hashes: true,
    allow_return_outside_function: true,
    ..oxc_parser::ParseOptions::default()
  };
  let ret = oxc_parser::Parser::new(allocator, copy, source_type)
    .with_options(options)
    .parse();
  if std::env::var_os("STYLEX_FLOW_CONVERTER_DEBUG").is_some() {
    for d in &ret.diagnostics {
      eprintln!("match subparse: {}", d.message);
    }
  }
  if !ret.diagnostics.is_empty() || ret.program.body.len() != ranges.len() {
    return unsupported(
      "match out of its context",
      ranges.first().map_or(0, |r| r.0),
    );
  }
  let mut out = Vec::with_capacity(ranges.len());
  for (statement, &(start, end, is_statement)) in ret.program.body.into_iter().zip(ranges.iter()) {
    let parsed = if is_statement {
      if statement.span().start != start || statement.span().end != end {
        return unsupported("match statement layout", start);
      }
      Parsed::Statement(statement)
    } else {
      let Statement::ExpressionStatement(expr) = statement else {
        return unsupported("match expression layout", start);
      };
      let Expression::ParenthesizedExpression(paren) = expr.unbox().expression else {
        return unsupported("match expression layout", start);
      };
      let inner = paren.unbox().expression;
      if inner.span().start != start || inner.span().end != end {
        return unsupported("match expression layout", start);
      }
      Parsed::Expression(inner)
    };
    out.push((start, end, Some(parsed)));
  }
  Ok(out)
}

/// The value oxc gives a string literal spelled `raw` (quotes included),
/// for strings whose value Flow's AST cannot spell (lone surrogates).
pub(crate) fn string_value<'a>(allocator: &'a Allocator, raw: &str) -> Option<oxc_str::JSStr<'a>> {
  let text: &'a str = allocator.alloc_str(&format!("({raw})"));
  let ret = oxc_parser::Parser::new(allocator, text, oxc_span::SourceType::mjs()).parse();
  if !ret.diagnostics.is_empty() {
    return None;
  }
  let Some(Statement::ExpressionStatement(expr)) = ret.program.body.into_iter().next() else {
    return None;
  };
  match expr.unbox().expression {
    Expression::ParenthesizedExpression(paren) => match paren.unbox().expression {
      Expression::StringLiteral(lit) => Some(lit.value),
      _ => None,
    },
    _ => None,
  }
}

/// The value and base oxc reads from the number literal `raw`, if oxc
/// accepts it.
pub(crate) fn number(allocator: &Allocator, raw: &str) -> Option<(f64, NumberBase)> {
  let text: &str = allocator.alloc_str(&format!("({raw})"));
  let ret = oxc_parser::Parser::new(allocator, text, oxc_span::SourceType::mjs()).parse();
  if !ret.diagnostics.is_empty() {
    return None;
  }
  let Some(Statement::ExpressionStatement(expr)) = ret.program.body.into_iter().next() else {
    return None;
  };
  match expr.unbox().expression {
    Expression::ParenthesizedExpression(paren) => match paren.unbox().expression {
      Expression::NumericLiteral(lit) if lit.span.size() as usize == raw.len() => {
        Some((lit.value, lit.base))
      },
      _ => None,
    },
    _ => None,
  }
}

/// The cooked value oxc gives a template element whose raw text is `raw`,
/// in a tagged template (`tagged`, where a bad escape cooks to `None`) or
/// not.
pub(crate) fn template_cooked<'a>(
  allocator: &'a Allocator,
  raw: &str,
  tagged: bool,
) -> Option<Option<oxc_str::JSStr<'a>>> {
  let text: &'a str = allocator.alloc_str(&if tagged {
    format!("x`{raw}`")
  } else {
    format!("`{raw}`")
  });
  let ret = oxc_parser::Parser::new(allocator, text, oxc_span::SourceType::mjs()).parse();
  if !ret.diagnostics.is_empty() {
    return None;
  }
  let Some(Statement::ExpressionStatement(expr)) = ret.program.body.into_iter().next() else {
    return None;
  };
  let quasi = match expr.unbox().expression {
    Expression::TemplateLiteral(tpl) => tpl.unbox().quasis.into_iter().next()?,
    Expression::TaggedTemplateExpression(tagged) => {
      tagged.unbox().quasi.quasis.into_iter().next()?
    },
    _ => return None,
  };
  Some(quasi.value.cooked)
}

#[cfg(test)]
mod tests {
  #[test]
  fn surrogate_strings() {
    let allocator = oxc_allocator::Allocator::default();
    let value = super::string_value(&allocator, r"'\uD800\uDC00'");
    assert!(value.is_some());
  }
}

/// Whether a parsed `match` has, outside any function in it, an `await`
/// (or `for await`) and a `return`: they read differently out of context.
pub(crate) fn context_uses(parsed: &Parsed<'_>) -> (bool, bool) {
  use oxc_ast_visit::{Visit, walk};
  struct Uses {
    awaits: bool,
    returns: bool,
  }
  impl<'a> Visit<'a> for Uses {
    fn visit_function(&mut self, _it: &Function<'a>, _flags: oxc_syntax::scope::ScopeFlags) {}
    fn visit_arrow_function_expression(&mut self, _it: &ArrowFunctionExpression<'a>) {}
    fn visit_await_expression(&mut self, it: &AwaitExpression<'a>) {
      self.awaits = true;
      walk::walk_await_expression(self, it);
    }
    fn visit_for_of_statement(&mut self, it: &ForOfStatement<'a>) {
      self.awaits |= it.r#await;
      walk::walk_for_of_statement(self, it);
    }
    fn visit_return_statement(&mut self, it: &ReturnStatement<'a>) {
      self.returns = true;
      walk::walk_return_statement(self, it);
    }
  }
  let mut uses = Uses {
    awaits: false,
    returns: false,
  };
  match parsed {
    Parsed::Expression(e) => uses.visit_expression(e),
    Parsed::Statement(s) => uses.visit_statement(s),
  }
  (uses.awaits, uses.returns)
}
