//! Patterns: bindings and assignment targets.

use flow_parser::ast;
use flow_parser::ast::pattern::Pattern as P;
use flow_parser::loc::Loc;
use oxc_ast::ast::*;
use oxc_span::{GetSpan, Span};

use crate::{Cx, R, unsupported};

type FPattern = ast::pattern::Pattern<Loc, Loc>;

impl<'a> Cx<'a, '_> {
  fn pattern_key(&self, key: &ast::pattern::object::Key<Loc, Loc>) -> R<(PropertyKey<'a>, bool)> {
    use ast::pattern::object::Key as K;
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
      K::Computed(computed) => (
        PropertyKey::from(self.expr(&computed.expression, None)?),
        true,
      ),
    })
  }

  /// A binding with an optional default (`x = 1` inside a pattern).
  fn binding_with_default(
    &self,
    pattern: &FPattern,
    default: &Option<crate::expr::FExpr>,
  ) -> R<BindingPattern<'a>> {
    let left = self.binding(pattern)?;
    match default {
      Some(default) => {
        let right = self.expr(default, None)?;
        let span = Span::new(left.span().start, right.span().end);
        Ok(BindingPattern::AssignmentPattern(
          self.alloc(AssignmentPattern::new(span, left, right, &self.b)),
        ))
      },
      None => Ok(left),
    }
  }

  pub(crate) fn binding_rest(&self, loc: &Loc, argument: &FPattern) -> R<BindingRestElement<'a>> {
    let argument = self.binding(argument)?;
    let own = self.span(loc);
    Ok(BindingRestElement::new(
      Span::new(own.start, argument.span().end),
      argument,
      &self.b,
    ))
  }

  pub(crate) fn binding(&self, pattern: &FPattern) -> R<BindingPattern<'a>> {
    crate::depth_check()?;
    Ok(match pattern {
      P::Identifier { inner, .. } => {
        BindingPattern::BindingIdentifier(self.alloc(self.binding_ident(&inner.name)))
      },
      P::Object { loc, inner } => {
        use ast::pattern::object::Property as OP;
        let mut properties = self.vec_with(inner.properties.len());
        let mut rest = None;
        for property in inner.properties.iter() {
          match property {
            OP::NormalProperty(prop) => {
              let (key, computed) = self.pattern_key(&prop.key)?;
              let value = self.binding_with_default(&prop.pattern, &prop.default)?;
              let own = self.span(&prop.loc);
              let span = Span::new(own.start.min(key.span().start), value.span().end);
              properties.push(BindingProperty::new(
                span,
                key,
                value,
                prop.shorthand,
                computed,
                &self.b,
              ));
            },
            OP::RestElement(r) => {
              // An object rest binds a name (oxc refuses a pattern).
              if !matches!(r.argument, P::Identifier { .. }) {
                return unsupported("object rest pattern", self.start(&r.loc));
              }
              rest = Some(self.alloc(self.binding_rest(&r.loc, &r.argument)?));
            },
          }
        }
        BindingPattern::ObjectPattern(self.alloc(ObjectPattern::new(
          self.pattern_span(loc),
          properties,
          rest,
          &self.b,
        )))
      },
      P::Array { loc, inner } => {
        use ast::pattern::array::Element as E;
        let mut elements = self.vec_with(inner.elements.len());
        let mut rest = None;
        for element in inner.elements.iter() {
          match element {
            E::NormalElement(el) => {
              elements.push(Some(self.binding_with_default(&el.argument, &el.default)?))
            },
            E::RestElement(r) => rest = Some(self.alloc(self.binding_rest(&r.loc, &r.argument)?)),
            E::Hole(_) => elements.push(None),
          }
        }
        BindingPattern::ArrayPattern(self.alloc(ArrayPattern::new(
          self.pattern_span(loc),
          elements,
          rest,
          &self.b,
        )))
      },
      P::Expression { loc, .. } => return unsupported("expression in a binding", self.start(loc)),
    })
  }

  /// An object or array pattern's span: to its closing bracket (an
  /// annotation or `?` after it is blanked).
  fn pattern_span(&self, loc: &Loc) -> Span {
    self.span(loc)
  }

  fn target_with_default(
    &self,
    pattern: &FPattern,
    default: &Option<crate::expr::FExpr>,
  ) -> R<AssignmentTargetMaybeDefault<'a>> {
    let binding = self.assign_target(pattern)?;
    match default {
      Some(default) => {
        let init = self.expr(default, None)?;
        let span = Span::new(self.paren_extent(binding.span()).start, init.span().end);
        // `[(a = 1)] = b`: oxc refuses a parenthesized default.
        if !self.paren_layers(span.start, span.end).is_empty() {
          return unsupported("parenthesized assignment target", span.start);
        }
        Ok(AssignmentTargetMaybeDefault::AssignmentTargetWithDefault(
          self.alloc(AssignmentTargetWithDefault::new(
            span, binding, init, &self.b,
          )),
        ))
      },
      None => Ok(AssignmentTargetMaybeDefault::from(binding)),
    }
  }

  fn target_rest(&self, loc: &Loc, argument: &FPattern) -> R<AssignmentTargetRest<'a>> {
    let target = self.assign_target(argument)?;
    let own = self.span(loc);
    Ok(AssignmentTargetRest::new(
      Span::new(own.start, self.paren_extent(target.span()).end),
      target,
      &self.b,
    ))
  }

  pub(crate) fn assign_target(&self, pattern: &FPattern) -> R<AssignmentTarget<'a>> {
    crate::depth_check()?;
    // `({a}) = b`: oxc refuses a parenthesized object or array target.
    if let P::Object { loc, .. } | P::Array { loc, .. } = pattern {
      let span = self.span(loc);
      if !self.paren_layers(span.start, span.end).is_empty() {
        return unsupported("parenthesized assignment target", span.start);
      }
    }
    Ok(match pattern {
      P::Identifier { inner, .. } => AssignmentTarget::from(
        SimpleAssignmentTarget::AssignmentTargetIdentifier(self.alloc(self.ident_ref(&inner.name))),
      ),
      P::Expression { inner, .. } => AssignmentTarget::from(self.simple_target(inner)?),
      P::Object { loc, inner } => {
        use ast::pattern::object::Property as OP;
        let mut properties = self.vec_with(inner.properties.len());
        let mut rest = None;
        for property in inner.properties.iter() {
          match property {
            OP::NormalProperty(prop) => {
              let shorthand_name = match (&prop.key, &prop.pattern) {
                (ast::pattern::object::Key::Identifier(_), P::Identifier { inner: id, .. })
                  if prop.shorthand =>
                {
                  Some(id)
                },
                _ => None,
              };
              if let Some(id) = shorthand_name {
                let binding = self.ident_ref(&id.name);
                let init = match &prop.default {
                  Some(default) => Some(self.expr(default, None)?),
                  None => None,
                };
                let end = init.as_ref().map_or(binding.span.end, |i| i.span().end);
                properties.push(
                  AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(self.alloc(
                    AssignmentTargetPropertyIdentifier::new(
                      Span::new(binding.span.start, end),
                      binding,
                      init,
                      &self.b,
                    ),
                  )),
                );
              } else {
                let (name, computed) = self.pattern_key(&prop.key)?;
                let binding = self.target_with_default(&prop.pattern, &prop.default)?;
                let own = self.span(&prop.loc);
                let span = Span::new(
                  own.start.min(name.span().start),
                  self.paren_extent(binding.span()).end,
                );
                properties.push(AssignmentTargetProperty::AssignmentTargetPropertyProperty(
                  self.alloc(AssignmentTargetPropertyProperty::new(
                    span, name, binding, computed, &self.b,
                  )),
                ));
              }
            },
            OP::RestElement(r) => {
              // An object rest takes a name or a member (oxc refuses a pattern).
              if matches!(r.argument, P::Object { .. } | P::Array { .. }) {
                return unsupported("object rest pattern", self.start(&r.loc));
              }
              rest = Some(self.alloc(self.target_rest(&r.loc, &r.argument)?));
            },
          }
        }
        AssignmentTarget::ObjectAssignmentTarget(self.alloc(ObjectAssignmentTarget::new(
          self.pattern_span(loc),
          properties,
          rest,
          &self.b,
        )))
      },
      P::Array { loc, inner } => {
        use ast::pattern::array::Element as E;
        let mut elements = self.vec_with(inner.elements.len());
        let mut rest = None;
        for element in inner.elements.iter() {
          match element {
            E::NormalElement(el) => {
              elements.push(Some(self.target_with_default(&el.argument, &el.default)?))
            },
            E::RestElement(r) => rest = Some(self.alloc(self.target_rest(&r.loc, &r.argument)?)),
            E::Hole(_) => elements.push(None),
          }
        }
        AssignmentTarget::ArrayAssignmentTarget(self.alloc(ArrayAssignmentTarget::new(
          self.pattern_span(loc),
          elements,
          rest,
          &self.b,
        )))
      },
    })
  }
}
