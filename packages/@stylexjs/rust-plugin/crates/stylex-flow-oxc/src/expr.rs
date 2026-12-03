//! Expressions.

use flow_parser::ast;
use flow_parser::ast::expression::ExpressionInner as X;
use flow_parser::loc::Loc;
use oxc_ast::ast::*;
use oxc_span::{GetSpan, Span};
use oxc_syntax::operator::{
  AssignmentOperator, BinaryOperator, LogicalOperator, UnaryOperator, UpdateOperator,
};

use crate::{Cx, R, unsupported};

pub(crate) type FExpr = ast::expression::Expression<Loc, Loc>;

fn binary_operator(op: &ast::expression::BinaryOperator) -> BinaryOperator {
  use ast::expression::BinaryOperator as B;
  match op {
    B::Equal => BinaryOperator::Equality,
    B::NotEqual => BinaryOperator::Inequality,
    B::StrictEqual => BinaryOperator::StrictEquality,
    B::StrictNotEqual => BinaryOperator::StrictInequality,
    B::LessThan => BinaryOperator::LessThan,
    B::LessThanEqual => BinaryOperator::LessEqualThan,
    B::GreaterThan => BinaryOperator::GreaterThan,
    B::GreaterThanEqual => BinaryOperator::GreaterEqualThan,
    B::LShift => BinaryOperator::ShiftLeft,
    B::RShift => BinaryOperator::ShiftRight,
    B::RShift3 => BinaryOperator::ShiftRightZeroFill,
    B::Plus => BinaryOperator::Addition,
    B::Minus => BinaryOperator::Subtraction,
    B::Mult => BinaryOperator::Multiplication,
    B::Exp => BinaryOperator::Exponential,
    B::Div => BinaryOperator::Division,
    B::Mod => BinaryOperator::Remainder,
    B::BitOr => BinaryOperator::BitwiseOR,
    B::Xor => BinaryOperator::BitwiseXOR,
    B::BitAnd => BinaryOperator::BitwiseAnd,
    B::In => BinaryOperator::In,
    B::Instanceof => BinaryOperator::Instanceof,
  }
}

fn assignment_operator(op: &Option<ast::expression::AssignmentOperator>) -> AssignmentOperator {
  use ast::expression::AssignmentOperator as A;
  match op {
    None => AssignmentOperator::Assign,
    Some(A::PlusAssign) => AssignmentOperator::Addition,
    Some(A::MinusAssign) => AssignmentOperator::Subtraction,
    Some(A::MultAssign) => AssignmentOperator::Multiplication,
    Some(A::ExpAssign) => AssignmentOperator::Exponential,
    Some(A::DivAssign) => AssignmentOperator::Division,
    Some(A::ModAssign) => AssignmentOperator::Remainder,
    Some(A::LShiftAssign) => AssignmentOperator::ShiftLeft,
    Some(A::RShiftAssign) => AssignmentOperator::ShiftRight,
    Some(A::RShift3Assign) => AssignmentOperator::ShiftRightZeroFill,
    Some(A::BitOrAssign) => AssignmentOperator::BitwiseOR,
    Some(A::BitXorAssign) => AssignmentOperator::BitwiseXOR,
    Some(A::BitAndAssign) => AssignmentOperator::BitwiseAnd,
    Some(A::NullishAssign) => AssignmentOperator::LogicalNullish,
    Some(A::AndAssign) => AssignmentOperator::LogicalAnd,
    Some(A::OrAssign) => AssignmentOperator::LogicalOr,
  }
}

/// The value of a string's or template's text with its escapes decoded, for
/// the escapes oxc reads the same in every context: `None` for anything
/// else (a raw line break in a string, a legacy octal or `\8`, a bad or
/// surrogate escape), which the caller leaves to oxc.
fn decode_escapes(text: &str, template: bool) -> Option<String> {
  let mut out = String::with_capacity(text.len());
  let mut chars = text.chars().peekable();
  while let Some(c) = chars.next() {
    match c {
      '\\' => {},
      '\n' | '\r' if !template => return None,
      _ => {
        out.push(c);
        continue;
      },
    }
    let escaped = chars.next()?;
    match escaped {
      'n' => out.push('\n'),
      't' => out.push('\t'),
      'r' => out.push('\r'),
      'b' => out.push('\u{8}'),
      'f' => out.push('\u{c}'),
      'v' => out.push('\u{b}'),
      '0' if !chars.peek().is_some_and(char::is_ascii_digit) => out.push('\0'),
      '0'..='9' => return None,
      'x' => {
        let hex: String = (0..2).map_while(|_| chars.next()).collect();
        if hex.len() != 2 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
          return None;
        }
        out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
      },
      'u' => {
        let code = if chars.peek() == Some(&'{') {
          chars.next();
          let mut hex = String::new();
          loop {
            match chars.next()? {
              '}' => break,
              h => hex.push(h),
            }
          }
          if hex.is_empty() || hex.len() > 8 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
          }
          u32::from_str_radix(&hex, 16).ok()?
        } else {
          let hex: String = (0..4).map_while(|_| chars.next()).collect();
          if hex.len() != 4 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
          }
          u32::from_str_radix(&hex, 16).ok()?
        };
        // Surrogates (lone or paired by two escapes): oxc's own encoding.
        out.push(char::from_u32(code)?);
      },
      // A line continuation.
      '\n' | '\u{2028}' | '\u{2029}' => {},
      '\r' => {
        if chars.peek() == Some(&'\n') {
          chars.next();
        }
      },
      other => out.push(other),
    }
  }
  Some(out)
}

/// Whether `raw` is a decimal number without separators or a legacy leading
/// zero (`12`, `1.5`, `.5`, `5.`, `1e-3`), which oxc reads as Rust's `f64`
/// parser does.
fn plain_decimal(raw: &str) -> bool {
  let b = raw.as_bytes();
  let mut i = 0;
  let digits = |i: &mut usize| {
    let start = *i;
    while *i < b.len() && b[*i].is_ascii_digit() {
      *i += 1;
    }
    *i - start
  };
  let int = digits(&mut i);
  if int > 1 && b[0] == b'0' {
    return false;
  }
  let mut frac = 0;
  if i < b.len() && b[i] == b'.' {
    i += 1;
    frac = digits(&mut i);
  }
  if int + frac == 0 {
    return false;
  }
  if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
    i += 1;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
      i += 1;
    }
    if digits(&mut i) == 0 {
      return false;
    }
  }
  i == b.len()
}

impl<'a> Cx<'a, '_> {
  /// The parentheses around `start..end`, innermost first: each pair's `(`
  /// and the end of its `)`.
  pub(crate) fn paren_layers(&self, mut start: u32, mut end: u32) -> Vec<(u32, u32)> {
    let mut layers = Vec::new();
    let len = self.bytes.len() as u32;
    loop {
      let Some(open) = self.prev_sig(start) else {
        break;
      };
      if self.byte(open) != b'(' {
        break;
      }
      let Some(close) = self.next_sig(end, len) else {
        break;
      };
      if self.byte(close) != b')' {
        break;
      }
      layers.push((open, close + 1));
      start = open;
      end = close + 1;
    }
    layers
  }

  /// Refuses an `as` cast as an operand of a binary or logical expression
  /// when blanking it regroups the operators: `1 + 2 as T * 3` is
  /// `(1 + 2) * 3` to Flow, but `1 + 2      * 3` to oxc.
  fn check_cast_operand(&self, e: &FExpr) -> R<()> {
    let loc = match &**e {
      X::AsExpression { loc, .. }
      | X::AsConstExpression { loc, .. }
      | X::TSSatisfies { loc, .. } => loc,
      _ => return Ok(()),
    };
    let span = self.span(loc);
    if !self.paren_layers(span.start, span.end).is_empty() {
      return Ok(());
    }
    // The operand, under any casts directly on it.
    let mut operand = e;
    loop {
      operand = match &**operand {
        X::AsExpression { inner, .. } => &inner.expression,
        X::AsConstExpression { inner, .. } => &inner.expression,
        X::TSSatisfies { inner, .. } => &inner.expression,
        _ => break,
      };
    }
    let operand_span = self.span(operand.loc());
    if !self
      .paren_layers(operand_span.start, operand_span.end)
      .is_empty()
    {
      return Ok(());
    }
    let tight = matches!(
      &**operand,
      X::Identifier { .. }
        | X::StringLiteral { .. }
        | X::NumberLiteral { .. }
        | X::BigIntLiteral { .. }
        | X::BooleanLiteral { .. }
        | X::NullLiteral { .. }
        | X::RegExpLiteral { .. }
        | X::This { .. }
        | X::Super { .. }
        | X::Member { .. }
        | X::OptionalMember { .. }
        | X::Call { .. }
        | X::OptionalCall { .. }
        | X::New { .. }
        | X::Array { .. }
        | X::Object { .. }
        | X::TemplateLiteral { .. }
        | X::TaggedTemplate { .. }
        | X::Function { .. }
        | X::Class { .. }
        | X::JSXElement { .. }
        | X::JSXFragment { .. }
        | X::Import { .. }
        | X::MetaProperty { .. }
        | X::TypeCast { .. }
    );
    if tight {
      return Ok(());
    }
    unsupported("cast regrouped by blanking", span.start)
  }

  /// `span` with the parentheses around it: a target's parentheses are not
  /// in the tree, but are in the spans of the nodes around it.
  pub(crate) fn paren_extent(&self, span: Span) -> Span {
    match self.paren_layers(span.start, span.end).last() {
      Some(&(open, close)) => Span::new(open, close),
      None => span,
    }
  }

  /// Wraps `expr` in the parentheses around it, as oxc keeps them
  /// (`preserve_parens`). `owner`: the `(` of the parent's own syntax that
  /// encloses the expression alone (`if (x)`, `f(x)`), not a group.
  pub(crate) fn parenthesize(
    &self,
    mut expr: Expression<'a>,
    owner: Option<u32>,
  ) -> Expression<'a> {
    let span = expr.span();
    let mut layers = self.paren_layers(span.start, span.end);
    if let (Some(owner), Some(&(open, _))) = (owner, layers.last())
      && owner == open
    {
      layers.pop();
    }
    for (index, (open, close)) in layers.into_iter().enumerate() {
      if index == 0 {
        match &mut expr {
          Expression::ArrowFunctionExpression(arrow) => arrow.pife = true,
          Expression::FunctionExpression(function) => function.pife = true,
          _ => {},
        }
      }
      expr = Expression::ParenthesizedExpression(self.alloc(ParenthesizedExpression::new(
        Span::new(open, close),
        expr,
        &self.b,
      )));
    }
    expr
  }

  /// An expression with the parentheses around it.
  pub(crate) fn expr(&self, e: &FExpr, owner: Option<u32>) -> R<Expression<'a>> {
    match &**e {
      // Casts are blanked: the operand is what oxc reads.
      X::TypeCast { inner, .. } => return self.expr(&inner.expression, owner),
      X::AsExpression { inner, .. } => return self.expr(&inner.expression, owner),
      X::AsConstExpression { inner, .. } => return self.expr(&inner.expression, owner),
      X::TSSatisfies { inner, .. } => return self.expr(&inner.expression, owner),
      _ => {},
    }
    crate::depth_check()?;
    let node = self.expr_node(e)?;
    Ok(self.parenthesize(node, owner))
  }

  /// The span of a node whose oxc span runs from its first child (with that
  /// child's parentheses) to its own end.
  fn from_child(&self, loc: &Loc, first: Span) -> Span {
    let own = self.span(loc);
    Span::new(own.start.min(first.start), own.end.max(first.end))
  }

  fn cover(&self, loc: &Loc, first: Span, last: Span) -> Span {
    let own = self.span(loc);
    Span::new(own.start.min(first.start), own.end.max(last.end))
  }

  pub(crate) fn string_literal(
    &self,
    loc: &Loc,
    _lit: &ast::StringLiteral<Loc>,
  ) -> R<StringLiteral<'a>> {
    self.string_at(self.span(loc))
  }

  /// A string literal's node, from its spelling at `span` (Flow's value is
  /// not used: oxc's reading decides, refusals included).
  pub(crate) fn string_at(&self, span: Span) -> R<StringLiteral<'a>> {
    let raw = self.slice(span.start, span.end);
    let inner = &raw[1..raw.len().saturating_sub(1).max(1)];
    let value = if !raw.contains(['\\', '\r', '\n']) {
      oxc_str::JSStr::from(inner)
    } else if let Some(value) = decode_escapes(inner, false) {
      oxc_str::JSStr::from_str_in(&value, &self.b)
    } else {
      // Anything else (a raw line break, a legacy or bad escape, a
      // surrogate): read by oxc on the literal alone, so what oxc refuses is
      // refused here too.
      match crate::subparse::string_value(self.b.allocator, raw) {
        Some(value) => value,
        None => return unsupported("string escapes", span.start),
      }
    };
    Ok(StringLiteral::new(
      span,
      value,
      Some(oxc_str::Str::from(raw)),
      &self.b,
    ))
  }

  pub(crate) fn number_literal(
    &self,
    loc: &Loc,
    lit: &ast::NumberLiteral<Loc>,
  ) -> R<NumericLiteral<'a>> {
    self.number_at(self.span(loc), lit.value)
  }

  /// A signed enum member value (`-1`), as oxc reads it: a negation.
  pub(crate) fn signed_literal(
    &self,
    loc: &Loc,
    literal: impl FnOnce(Span) -> R<Expression<'a>>,
  ) -> R<Expression<'a>> {
    let span = self.span(loc);
    if self.byte(span.start) != b'-' {
      return literal(span);
    }
    let Some(digits) = self.next_sig(span.start + 1, span.end) else {
      return unsupported("enum value", span.start);
    };
    let argument = literal(Span::new(digits, span.end))?;
    Ok(Expression::UnaryExpression(self.alloc(
      UnaryExpression::new(span, UnaryOperator::UnaryNegation, argument, &self.b),
    )))
  }

  /// A number literal's node, from its spelling at `span`, read as oxc reads
  /// it (Flow's value can differ in the last bit, and Flow accepts some
  /// spellings oxc refuses).
  pub(crate) fn number_at(&self, span: Span, _flow_value: f64) -> R<NumericLiteral<'a>> {
    let raw = self.slice(span.start, span.end);
    // oxc refuses a name or digit right after a number (`3in`).
    let after = self.byte(span.end);
    if after.is_ascii_alphanumeric() || matches!(after, b'_' | b'$' | b'\\') || after >= 0x80 {
      return unsupported("number spelling", span.start);
    }
    let (value, base) = match plain_decimal(raw)
      .then(|| raw.parse::<f64>().ok())
      .flatten()
    {
      Some(value) => (value, self.decimal_base(raw, value)),
      None => match crate::subparse::number(self.b.allocator, raw) {
        Some(read) => read,
        None => return unsupported("number spelling", span.start),
      },
    };
    Ok(NumericLiteral::new(
      span,
      value,
      Some(oxc_str::Str::from(raw)),
      base,
      &self.b,
    ))
  }

  fn decimal_base(&self, raw: &str, value: f64) -> NumberBase {
    if raw.contains('.') {
      NumberBase::Float
    } else if raw.contains(['e', 'E']) {
      if value.fract() == 0.0 {
        NumberBase::Decimal
      } else {
        NumberBase::Float
      }
    } else {
      NumberBase::Decimal
    }
  }

  pub(crate) fn bigint_literal(&self, loc: &Loc) -> R<BigIntLiteral<'a>> {
    self.bigint_at(self.span(loc))
  }

  pub(crate) fn bigint_at(&self, span: Span) -> R<BigIntLiteral<'a>> {
    let raw = self.slice(span.start, span.end);
    let digits = raw.strip_suffix('n').unwrap_or(raw);
    if digits.len() > 1
      && digits.as_bytes()[0] == b'0'
      && matches!(
        digits.as_bytes()[1],
        b'x' | b'X' | b'o' | b'O' | b'b' | b'B'
      )
    {
      return unsupported("non-decimal bigints", span.start);
    }
    // Separators: oxc's placement rules are not checked here.
    if digits.contains('_') {
      return unsupported("bigint separators", span.start);
    }
    let after = self.byte(span.end);
    if after.is_ascii_alphanumeric() || matches!(after, b'_' | b'$' | b'\\') || after >= 0x80 {
      return unsupported("number spelling", span.start);
    }
    let value = oxc_str::Str::from(digits);
    Ok(BigIntLiteral::new(
      span,
      value,
      Some(oxc_str::Str::from(raw)),
      BigintBase::Decimal,
      &self.b,
    ))
  }

  fn regexp_literal(&self, loc: &Loc) -> R<RegExpLiteral<'a>> {
    let span = self.span(loc);
    let raw = self.slice(span.start, span.end);
    let Some(last) = raw.rfind('/') else {
      return unsupported("regular expression", span.start);
    };
    let pattern = &raw[1..last];
    let mut flags = RegExpFlags::empty();
    for c in raw[last + 1..].chars() {
      let flag = match c {
        'g' => RegExpFlags::G,
        'i' => RegExpFlags::I,
        'm' => RegExpFlags::M,
        's' => RegExpFlags::S,
        'u' => RegExpFlags::U,
        'y' => RegExpFlags::Y,
        'd' => RegExpFlags::D,
        'v' => RegExpFlags::V,
        _ => return unsupported("regular expression flags", span.start),
      };
      // oxc refuses a repeated flag, and `u` with `v`.
      if flags.contains(flag)
        || (flag == RegExpFlags::V && flags.contains(RegExpFlags::U))
        || (flag == RegExpFlags::U && flags.contains(RegExpFlags::V))
      {
        return unsupported("regular expression flags", span.start);
      }
      flags |= flag;
    }
    Ok(RegExpLiteral::new(
      span,
      RegExp {
        pattern: RegExpPattern {
          text: oxc_str::Str::from(pattern),
          pattern: None,
        },
        flags,
      },
      Some(oxc_str::Str::from(raw)),
      &self.b,
    ))
  }

  pub(crate) fn template_literal(
    &self,
    loc: &Loc,
    tpl: &ast::expression::TemplateLiteral<Loc, Loc>,
    tagged: bool,
  ) -> R<TemplateLiteral<'a>> {
    let span = self.span(loc);
    let mut expressions = self.vec_with(tpl.expressions.len());
    for e in tpl.expressions.iter() {
      expressions.push(self.expr(e, None)?);
    }
    let mut quasis = self.vec_with(tpl.quasis.len());
    let len = self.bytes.len() as u32;
    for (index, quasi) in tpl.quasis.iter().enumerate() {
      let start = if index == 0 {
        span.start + 1
      } else {
        let previous: &Expression<'a> = &expressions[index - 1];
        match self.next_sig(previous.span().end, len) {
          Some(close) if self.byte(close) == b'}' => close + 1,
          _ => return unsupported("template layout", span.start),
        }
      };
      let end = if quasi.tail {
        span.end - 1
      } else {
        let next: &Expression<'a> = &expressions[index];
        match self.prev_sig(next.span().start) {
          Some(open) if self.byte(open) == b'{' && open >= 1 && self.byte(open - 1) == b'$' => {
            open - 1
          },
          _ => return unsupported("template layout", span.start),
        }
      };
      let raw_text = self.slice(start, end);
      let (raw, cooked) = if raw_text.contains(['\\', '\r']) {
        let raw = if raw_text.contains('\r') {
          oxc_str::Str::from_str_in(&raw_text.replace("\r\n", "\n").replace('\r', "\n"), &self.b)
        } else {
          oxc_str::Str::from(raw_text)
        };
        // Escapes: cooked as oxc cooks them. Common ones here; the rest (and
        // line breaks) by oxc on the element alone, so bad escapes are errors
        // untagged and `None` tagged.
        let cooked = match (!raw_text.contains('\r'))
          .then(|| decode_escapes(raw_text, true))
          .flatten()
        {
          Some(value) => Some(oxc_str::JSStr::from_str_in(&value, &self.b)),
          None => match crate::subparse::template_cooked(self.b.allocator, raw_text, tagged) {
            Some(cooked) => cooked,
            None => return unsupported("template escapes", start),
          },
        };
        (raw, cooked)
      } else {
        (
          oxc_str::Str::from(raw_text),
          Some(oxc_str::JSStr::from(raw_text)),
        )
      };
      quasis.push(TemplateElement::new(
        Span::new(start, end),
        TemplateElementValue { raw, cooked },
        quasi.tail,
        &self.b,
      ));
    }
    Ok(TemplateLiteral::new(span, quasis, expressions, &self.b))
  }

  /// Call or `new` arguments. `list`: the argument list's location (with
  /// its parentheses).
  fn arguments(
    &self,
    list: &ast::expression::ArgList<Loc, Loc>,
  ) -> R<oxc_allocator::Vec<'a, Argument<'a>>> {
    let open = self.start(&list.loc);
    let owner = (list.arguments.len() == 1).then_some(open);
    let mut out = self.vec_with(list.arguments.len());
    for arg in list.arguments.iter() {
      out.push(match arg {
        ast::expression::ExpressionOrSpread::Expression(e) => Argument::from(self.expr(e, owner)?),
        ast::expression::ExpressionOrSpread::Spread(spread) => {
          Argument::SpreadElement(self.alloc(self.spread(spread)?))
        },
      });
    }
    Ok(out)
  }

  pub(crate) fn spread(
    &self,
    spread: &ast::expression::SpreadElement<Loc, Loc>,
  ) -> R<SpreadElement<'a>> {
    let argument = self.expr(&spread.argument, None)?;
    let span = self.from_child(&spread.loc, argument.span());
    Ok(SpreadElement::new(
      Span::new(self.span(&spread.loc).start, span.end),
      argument,
      &self.b,
    ))
  }

  pub(crate) fn property_key(
    &self,
    key: &ast::expression::object::Key<Loc, Loc>,
  ) -> R<(PropertyKey<'a>, bool)> {
    use ast::expression::object::Key as K;
    Ok(match key {
      K::Identifier(id) => (
        PropertyKey::StaticIdentifier(self.alloc(self.ident_name(id))),
        false,
      ),
      K::StringLiteral((loc, lit)) => {
        let lit = self.string_literal(loc, lit)?;
        (PropertyKey::StringLiteral(self.alloc(lit)), false)
      },
      K::NumberLiteral((loc, lit)) => {
        let lit = self.number_literal(loc, lit)?;
        (PropertyKey::NumericLiteral(self.alloc(lit)), false)
      },
      K::BigIntLiteral((loc, _)) => {
        let lit = self.bigint_literal(loc)?;
        (PropertyKey::BigIntLiteral(self.alloc(lit)), false)
      },
      K::PrivateName(name) => (
        PropertyKey::PrivateIdentifier(self.alloc(self.private_name(name)?)),
        false,
      ),
      K::Computed(computed) => (
        PropertyKey::from(self.expr(&computed.expression, None)?),
        true,
      ),
    })
  }

  pub(crate) fn private_name(&self, name: &ast::PrivateName<Loc>) -> R<PrivateIdentifier<'a>> {
    // Flow's location for a method's private key can start at the method:
    // the name is the `#` and the identifier before the end.
    let end = self.span(&name.loc).end;
    let start = end.checked_sub(name.name.len() as u32 + 1).unwrap_or(0);
    if self.byte(start) != b'#' || self.slice(start + 1, end) != &*name.name {
      return unsupported("private name", end);
    }
    let span = Span::new(start, end);
    Ok(PrivateIdentifier::new(
      span,
      self.ident(&name.name, Span::new(start + 1, end)),
      &self.b,
    ))
  }

  fn member(
    &self,
    loc: &Loc,
    member: &ast::expression::Member<Loc, Loc>,
    object: Expression<'a>,
    optional: bool,
  ) -> R<MemberExpression<'a>> {
    use ast::expression::member::Property as P;
    let span = self.from_child(loc, object.span());
    Ok(match &member.property {
      P::PropertyIdentifier(id) => MemberExpression::StaticMemberExpression(self.alloc(
        StaticMemberExpression::new(span, object, self.ident_name(id), optional, &self.b),
      )),
      P::PropertyPrivateName(name) => MemberExpression::PrivateFieldExpression(self.alloc(
        PrivateFieldExpression::new(span, object, self.private_name(name)?, optional, &self.b),
      )),
      P::PropertyExpression(e) => {
        let expression = self.expr(e, None)?;
        MemberExpression::ComputedMemberExpression(self.alloc(ComputedMemberExpression::new(
          span, object, expression, optional, &self.b,
        )))
      },
    })
  }

  fn call(
    &self,
    loc: &Loc,
    call: &ast::expression::Call<Loc, Loc>,
    callee: Expression<'a>,
    optional: bool,
  ) -> R<CallExpression<'a>> {
    let arguments = self.arguments(&call.arguments)?;
    let span = self.from_child(loc, callee.span());
    Ok(CallExpression::new(
      span, callee, None, arguments, optional, &self.b,
    ))
  }

  fn is_chain(e: &FExpr) -> bool {
    matches!(&**e, X::OptionalMember { .. } | X::OptionalCall { .. })
  }

  /// The object or callee of a chain link: the rest of the chain unless
  /// parenthesized (a group ends a chain).
  fn chain_object(&self, e: &FExpr) -> R<Expression<'a>> {
    if Self::is_chain(e) {
      let span = self.span(e.loc());
      if self.paren_layers(span.start, span.end).is_empty() {
        return Ok(Expression::from(self.chain_element(e)?));
      }
    }
    self.expr(e, None)
  }

  fn chain_element(&self, e: &FExpr) -> R<ChainElement<'a>> {
    use ast::expression::{OptionalCallKind, OptionalMemberKind};
    crate::depth_check()?;
    match &**e {
      X::OptionalMember { loc, inner } => {
        let optional = match inner.optional {
          OptionalMemberKind::Optional => true,
          OptionalMemberKind::NonOptional => false,
          OptionalMemberKind::AssertNonnull { .. } => {
            return unsupported("non-null assertions", self.start(loc));
          },
        };
        let object = self.chain_object(&inner.member.object)?;
        Ok(ChainElement::from(self.member(
          loc,
          &inner.member,
          object,
          optional,
        )?))
      },
      X::OptionalCall { loc, inner } => {
        let optional = match inner.optional {
          OptionalCallKind::Optional => true,
          OptionalCallKind::NonOptional => false,
          OptionalCallKind::AssertNonnull { .. } => {
            return unsupported("non-null assertions", self.start(loc));
          },
        };
        let callee = self.chain_object(&inner.call.callee)?;
        let call = self.call(loc, &inner.call, callee, optional)?;
        Ok(ChainElement::CallExpression(self.alloc(call)))
      },
      _ => unsupported("chain", self.start(e.loc())),
    }
  }

  pub(crate) fn simple_target(&self, e: &FExpr) -> R<SimpleAssignmentTarget<'a>> {
    // Parentheses around a target are not kept (oxc's cover grammar).
    let node = match &**e {
      X::TypeCast { inner, .. } => return self.simple_target(&inner.expression),
      X::AsExpression { inner, .. } => return self.simple_target(&inner.expression),
      X::Identifier { inner, .. } => {
        return Ok(SimpleAssignmentTarget::AssignmentTargetIdentifier(
          self.alloc(self.ident_ref(inner)),
        ));
      },
      _ => self.expr_node(e)?,
    };
    match node {
      Expression::Identifier(id) => Ok(SimpleAssignmentTarget::AssignmentTargetIdentifier(id)),
      expr @ match_member_expression!(Expression) => {
        Ok(SimpleAssignmentTarget::from(expr.into_member_expression()))
      },
      _ => unsupported("assignment target", self.start(e.loc())),
    }
  }

  pub(crate) fn expr_node(&self, e: &FExpr) -> R<Expression<'a>> {
    Ok(match &**e {
      X::Identifier { inner, .. } => Expression::Identifier(self.alloc(self.ident_ref(inner))),
      X::This { loc, .. } => {
        Expression::ThisExpression(self.alloc(ThisExpression::new(self.span(loc), &self.b)))
      },
      X::Super { loc, .. } => Expression::Super(self.alloc(Super::new(self.span(loc), &self.b))),
      X::StringLiteral { loc, inner } => {
        Expression::StringLiteral(self.alloc(self.string_literal(loc, inner)?))
      },
      X::BooleanLiteral { loc, inner } => Expression::BooleanLiteral(
        self.alloc(BooleanLiteral::new(self.span(loc), inner.value, &self.b)),
      ),
      X::NullLiteral { loc, .. } => {
        Expression::NullLiteral(self.alloc(NullLiteral::new(self.span(loc), &self.b)))
      },
      X::NumberLiteral { loc, inner } => {
        Expression::NumericLiteral(self.alloc(self.number_literal(loc, inner)?))
      },
      X::BigIntLiteral { loc, .. } => {
        Expression::BigIntLiteral(self.alloc(self.bigint_literal(loc)?))
      },
      X::RegExpLiteral { loc, .. } => {
        Expression::RegExpLiteral(self.alloc(self.regexp_literal(loc)?))
      },
      X::TemplateLiteral { loc, inner } => {
        let tpl = self.template_literal(loc, inner, false)?;
        Expression::TemplateLiteral(self.alloc(tpl))
      },
      X::TaggedTemplate { loc, inner } => {
        let tag = self.expr(&inner.tag, None)?;
        // oxc refuses a tagged template in an optional chain (`a?.b<T>``).
        if matches!(tag, Expression::ChainExpression(_)) {
          return unsupported("tagged template in an optional chain", tag.span().start);
        }
        let quasi = self.template_literal(&inner.quasi.0, &inner.quasi.1, true)?;
        let span = self.cover(loc, tag.span(), quasi.span);
        Expression::TaggedTemplateExpression(self.alloc(TaggedTemplateExpression::new(
          span, tag, None, quasi, &self.b,
        )))
      },
      X::Array { loc, inner } => {
        let span = self.span(loc);
        let mut elements = self.vec_with(inner.elements.len());
        let mut cursor = span.start + 1;
        let len = self.bytes.len() as u32;
        for element in inner.elements.iter() {
          let converted = match element {
            ast::expression::ArrayElement::Expression(e) => {
              ArrayExpressionElement::from(self.expr(e, None)?)
            },
            ast::expression::ArrayElement::Spread(spread) => {
              ArrayExpressionElement::SpreadElement(self.alloc(self.spread(spread)?))
            },
            ast::expression::ArrayElement::Hole(_) => {
              let Some(comma) = self.next_sig(cursor, len).filter(|&c| self.byte(c) == b',') else {
                return unsupported("array hole", cursor);
              };
              ArrayExpressionElement::Elision(
                self.alloc(Elision::new(Span::new(comma, comma + 1), &self.b)),
              )
            },
          };
          let end = converted.span().end;
          cursor = match self.next_sig(end, len) {
            Some(comma) if self.byte(comma) == b',' => comma + 1,
            _ => end,
          };
          elements.push(converted);
        }
        Expression::ArrayExpression(self.alloc(ArrayExpression::new(span, elements, &self.b)))
      },
      X::Object { loc, inner } => {
        let mut properties = self.vec_with(inner.properties.len());
        for property in inner.properties.iter() {
          properties.push(self.object_property(property)?);
        }
        Expression::ObjectExpression(self.alloc(ObjectExpression::new(
          self.span(loc),
          properties,
          &self.b,
        )))
      },
      X::Function { loc, inner } => {
        let function = self.function(loc, inner, FunctionType::FunctionExpression)?;
        Expression::FunctionExpression(self.alloc(function))
      },
      X::ArrowFunction { loc, inner } => {
        let arrow = self.arrow(loc, inner)?;
        Expression::ArrowFunctionExpression(self.alloc(arrow))
      },
      X::Class { loc, inner } => {
        let class = self.class(loc, inner, ClassType::ClassExpression)?;
        Expression::ClassExpression(self.alloc(class))
      },
      X::Unary { loc, inner } => {
        use ast::expression::UnaryOperator as U;
        let argument = self.expr(&inner.argument, None)?;
        let own = self.span(loc);
        let span = Span::new(own.start, own.end.max(argument.span().end));
        let operator = match inner.operator {
          U::Minus => UnaryOperator::UnaryNegation,
          U::Plus => UnaryOperator::UnaryPlus,
          U::Not => UnaryOperator::LogicalNot,
          U::BitNot => UnaryOperator::BitwiseNot,
          U::Typeof => UnaryOperator::Typeof,
          U::Void => UnaryOperator::Void,
          U::Delete => UnaryOperator::Delete,
          U::Await => {
            self.check_class_init("await in a class initializer", span.start)?;
            return Ok(Expression::AwaitExpression(
              self.alloc(AwaitExpression::new(span, argument, &self.b)),
            ));
          },
          U::Nonnull => return unsupported("non-null assertions", own.start),
        };
        Expression::UnaryExpression(
          self.alloc(UnaryExpression::new(span, operator, argument, &self.b)),
        )
      },
      X::Update { loc, inner } => {
        let argument = self.simple_target(&inner.argument)?;
        let extent = self.paren_extent(argument.span());
        let operator = match inner.operator {
          ast::expression::UpdateOperator::Increment => UpdateOperator::Increment,
          ast::expression::UpdateOperator::Decrement => UpdateOperator::Decrement,
        };
        let own = self.span(loc);
        Expression::UpdateExpression(self.alloc(UpdateExpression::new(
          Span::new(own.start.min(extent.start), own.end.max(extent.end)),
          operator,
          inner.prefix,
          argument,
          &self.b,
        )))
      },
      X::Binary { loc, inner } => {
        self.check_cast_operand(&inner.left)?;
        self.check_cast_operand(&inner.right)?;
        let left = self.expr(&inner.left, None)?;
        let right = self.expr(&inner.right, None)?;
        let span = self.cover(loc, left.span(), right.span());
        Expression::BinaryExpression(self.alloc(BinaryExpression::new(
          span,
          left,
          binary_operator(&inner.operator),
          right,
          &self.b,
        )))
      },
      X::Logical { loc, inner } => {
        self.check_cast_operand(&inner.left)?;
        self.check_cast_operand(&inner.right)?;
        let left = self.expr(&inner.left, None)?;
        let right = self.expr(&inner.right, None)?;
        let span = self.cover(loc, left.span(), right.span());
        let operator = match inner.operator {
          ast::expression::LogicalOperator::Or => LogicalOperator::Or,
          ast::expression::LogicalOperator::And => LogicalOperator::And,
          ast::expression::LogicalOperator::NullishCoalesce => LogicalOperator::Coalesce,
        };
        Expression::LogicalExpression(
          self.alloc(LogicalExpression::new(span, left, operator, right, &self.b)),
        )
      },
      X::Conditional { loc, inner } => {
        let test = self.expr(&inner.test, None)?;
        let consequent = self.expr(&inner.consequent, None)?;
        let alternate = self.expr(&inner.alternate, None)?;
        let span = self.cover(loc, test.span(), alternate.span());
        Expression::ConditionalExpression(self.alloc(ConditionalExpression::new(
          span, test, consequent, alternate, &self.b,
        )))
      },
      X::Assignment { loc, inner } => {
        let left = self.assign_target(&inner.left)?;
        let right = self.expr(&inner.right, None)?;
        let own = self.span(loc);
        let span = Span::new(own.start, own.end.max(right.span().end));
        Expression::AssignmentExpression(self.alloc(AssignmentExpression::new(
          span,
          assignment_operator(&inner.operator),
          left,
          right,
          &self.b,
        )))
      },
      X::Sequence { inner, loc } => {
        let mut expressions = self.vec_with(inner.expressions.len());
        for e in inner.expressions.iter() {
          expressions.push(self.expr(e, None)?);
        }
        let (Some(first), Some(last)) = (expressions.first(), expressions.last()) else {
          return unsupported("empty sequence", self.start(loc));
        };
        let span = Span::new(first.span().start, last.span().end);
        Expression::SequenceExpression(self.alloc(SequenceExpression::new(
          span,
          expressions,
          &self.b,
        )))
      },
      X::Member { loc, inner } => {
        let object = self.expr(&inner.object, None)?;
        Expression::from(self.member(loc, inner, object, false)?)
      },
      X::OptionalMember { .. } | X::OptionalCall { .. } => {
        let element = self.chain_element(e)?;
        let span = element.span();
        Expression::ChainExpression(self.alloc(ChainExpression::new(span, element, &self.b)))
      },
      X::Call { loc, inner } => {
        let callee = self.expr(&inner.callee, None)?;
        let call = self.call(loc, inner, callee, false)?;
        Expression::CallExpression(self.alloc(call))
      },
      X::New { loc, inner } => {
        let callee = self.expr(&inner.callee, None)?;
        // oxc refuses `new super()` (`new super.x()` is fine), and an
        // optional chain as the callee (`new a?.b`).
        if matches!(callee, Expression::Super(_)) {
          return unsupported("new super()", callee.span().start);
        }
        if matches!(callee, Expression::ChainExpression(_)) {
          return unsupported("optional chain in new", callee.span().start);
        }
        let arguments = match &inner.arguments {
          Some(list) => self.arguments(list)?,
          None => self.vec(),
        };
        let own = self.span(loc);
        // With no argument list, what follows in the rewritten text may
        // extend the callee (`new F<T>.x` reads `new F   .x`), and oxc refuses
        // an optional chain on it.
        if inner.arguments.is_none() {
          let end = own.end.max(callee.span().end);
          if let Some(next) = self.next_sig(end, self.bytes.len() as u32) {
            let continues = match self.byte(next) {
              b'.' | b'[' | b'`' | b'(' => true,
              b'?' => self.byte(next + 1) == b'.' && !self.byte(next + 2).is_ascii_digit(),
              _ => false,
            };
            if continues {
              return unsupported("new without arguments followed by this", next);
            }
          }
        }
        Expression::NewExpression(self.alloc(NewExpression::new(
          Span::new(own.start, own.end.max(callee.span().end)),
          callee,
          None,
          arguments,
          &self.b,
        )))
      },
      X::Import { loc, inner } => {
        let start = self.start(loc);
        let len = self.bytes.len() as u32;
        // `import(`, or `import.defer(` (the phase is a name after a `.`).
        let mut after = start + "import".len() as u32;
        if inner.phase.is_some() {
          after = match self.next_sig(after, len) {
            Some(dot) if self.byte(dot) == b'.' => match self.next_sig(dot + 1, len) {
              Some(name) if self.text[name as usize..].starts_with("defer") => name + 5,
              _ => return unsupported("import phase", start),
            },
            _ => return unsupported("import phase", start),
          };
        }
        let open = self
          .next_sig(after, len)
          .filter(|&at| self.byte(at) == b'(');
        let owner = if inner.options.is_none() { open } else { None };
        let source = self.expr(&inner.argument, owner)?;
        let options = match &inner.options {
          Some(options) => Some(self.expr(options, None)?),
          None => None,
        };
        let phase = match inner.phase {
          Some(ast::statement::ImportPhase::Defer) => Some(ImportPhase::Defer),
          None => None,
        };
        Expression::ImportExpression(self.alloc(ImportExpression::new(
          self.span(loc),
          source,
          options,
          phase,
          &self.b,
        )))
      },
      X::MetaProperty { loc, inner } => {
        let span = self.span(loc);
        match (&*inner.meta.name, &*inner.property.name) {
          ("new", "target") if self.regular_depth.get() == 0 => {
            return unsupported("new.target outside a function", span.start);
          },
          ("new", "target") => Expression::NewTarget(self.alloc(NewTarget::new(span, &self.b))),
          ("import", "meta") if !self.module.get() => {
            return unsupported("import.meta in a script", span.start);
          },
          ("import", "meta") => Expression::ImportMeta(self.alloc(ImportMeta::new(span, &self.b))),
          _ => return unsupported("meta property", span.start),
        }
      },
      X::Yield { loc, inner } => {
        self.check_class_init("yield in a class initializer", self.start(loc))?;
        let argument = match &inner.argument {
          Some(arg) => Some(self.expr(arg, None)?),
          None => None,
        };
        let own = self.span(loc);
        let end = argument
          .as_ref()
          .map_or(own.end, |a| own.end.max(a.span().end));
        Expression::YieldExpression(self.alloc(YieldExpression::new(
          Span::new(own.start, end),
          inner.delegate,
          argument,
          &self.b,
        )))
      },
      X::JSXElement { loc, inner } => {
        Expression::JSXElement(self.alloc(self.jsx_element(loc, inner)?))
      },
      X::JSXFragment { loc, inner } => {
        Expression::JSXFragment(self.alloc(self.jsx_fragment(loc, inner)?))
      },
      X::Match { loc, .. } => match self.take_match(loc)? {
        crate::subparse::Parsed::Expression(e) => e,
        crate::subparse::Parsed::Statement(_) => return unsupported("match", self.start(loc)),
      },
      X::Record { loc, .. } => return unsupported("records", self.start(loc)),
      X::ModuleRefLiteral { loc, .. } => return unsupported("module references", self.start(loc)),
      X::TypeCast { .. }
      | X::AsExpression { .. }
      | X::AsConstExpression { .. }
      | X::TSSatisfies { .. } => {
        return unsupported("cast", self.start(e.loc()));
      },
    })
  }

  fn object_property(
    &self,
    property: &ast::expression::object::Property<Loc, Loc>,
  ) -> R<ObjectPropertyKind<'a>> {
    use ast::expression::object::{NormalProperty as N, Property as P};
    match property {
      P::SpreadProperty(spread) => {
        let argument = self.expr(&spread.argument, None)?;
        let own = self.span(&spread.loc);
        Ok(ObjectPropertyKind::SpreadProperty(self.alloc(
          SpreadElement::new(
            Span::new(own.start, own.end.max(argument.span().end)),
            argument,
            &self.b,
          ),
        )))
      },
      P::NormalProperty(normal) => {
        let (loc, key, value, kind, method, shorthand) = match normal {
          N::Init {
            loc,
            key,
            value,
            shorthand,
          } => {
            let (key, computed) = self.property_key(key)?;
            let value = self.expr(value, None)?;
            (
              loc,
              (key, computed),
              value,
              PropertyKind::Init,
              false,
              *shorthand,
            )
          },
          N::Method { loc, key, value } => {
            let key = self.property_key(key)?;
            let function = self.method_function(&value.0, &value.1)?;
            (
              loc,
              key,
              Expression::FunctionExpression(self.alloc(function)),
              PropertyKind::Init,
              true,
              false,
            )
          },
          N::Get {
            loc, key, value, ..
          } => {
            let key = self.property_key(key)?;
            let function = self.method_function(&value.0, &value.1)?;
            (
              loc,
              key,
              Expression::FunctionExpression(self.alloc(function)),
              PropertyKind::Get,
              false,
              false,
            )
          },
          N::Set {
            loc, key, value, ..
          } => {
            let key = self.property_key(key)?;
            let function = self.method_function(&value.0, &value.1)?;
            (
              loc,
              key,
              Expression::FunctionExpression(self.alloc(function)),
              PropertyKind::Set,
              false,
              false,
            )
          },
        };
        let own = self.span(loc);
        let span = Span::new(own.start, own.end.max(value.span().end));
        Ok(ObjectPropertyKind::ObjectProperty(self.alloc(
          ObjectProperty::new(span, kind, key.0, value, method, shorthand, key.1, &self.b),
        )))
      },
    }
  }
}
