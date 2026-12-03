//! JSX.

use flow_parser::ast;
use flow_parser::ast::jsx;
use flow_parser::loc::Loc;
use oxc_ast::ast::*;
use oxc_span::{GetSpan, Span};

use crate::{Cx, R, unsupported};

impl<'a> Cx<'a, '_> {
  fn jsx_identifier(&self, id: &jsx::Identifier<Loc, Loc>) -> JSXIdentifier<'a> {
    let span = self.span(&id.loc);
    // Escapes: oxc refuses some (escaped keywords) by rules not checked here.
    if self.slice(span.start, span.end).contains('\\') {
      self.refuse("escaped JSX name", span.start);
    }
    JSXIdentifier::new(
      span,
      oxc_str::Str::from(self.slice(span.start, span.end)),
      &self.b,
    )
  }

  fn jsx_reference(&self, id: &jsx::Identifier<Loc, Loc>) -> IdentifierReference<'a> {
    let span = self.span(&id.loc);
    if self.slice(span.start, span.end).contains('\\') {
      self.refuse("escaped JSX name", span.start);
    }
    IdentifierReference::new(span, self.ident(&id.name, span), &self.b)
  }

  fn jsx_member(&self, member: &jsx::MemberExpression<Loc, Loc>) -> JSXMemberExpression<'a> {
    // oxc refuses `-` in a member name (`<a.b-c>`).
    if member.property.name.contains('-') {
      self.refuse("hyphen in a JSX member name", self.start(&member.loc));
    }
    let object = match &member.object {
      jsx::member_expression::Object::Identifier(id) => {
        if &*id.name == "this" {
          JSXMemberExpressionObject::ThisExpression(
            self.alloc(ThisExpression::new(self.span(&id.loc), &self.b)),
          )
        } else {
          JSXMemberExpressionObject::IdentifierReference(self.alloc(self.jsx_reference(id)))
        }
      },
      jsx::member_expression::Object::MemberExpression(inner) => {
        JSXMemberExpressionObject::MemberExpression(self.alloc(self.jsx_member(inner)))
      },
    };
    JSXMemberExpression::new(
      self.span(&member.loc),
      object,
      self.jsx_identifier(&member.property),
      &self.b,
    )
  }

  fn jsx_name(&self, name: &jsx::Name<Loc, Loc>) -> R<JSXElementName<'a>> {
    Ok(match name {
      jsx::Name::Identifier(id) => {
        let span = self.span(&id.loc);
        if self.slice(span.start, span.end).contains('\\') {
          return unsupported("escaped JSX name", span.start);
        }
        let text = &*id.name;
        let contains_dash = text.contains('-');
        let is_reference = !contains_dash
          && match text.as_bytes().first() {
            Some(b) if !b.is_ascii() => true,
            Some(&b) if b < b'a' => true,
            Some(_) => false,
            None => return unsupported("empty JSX name", self.start(&id.loc)),
          };
        if is_reference {
          JSXElementName::IdentifierReference(self.alloc(self.jsx_reference(id)))
        } else if text == "this" {
          JSXElementName::ThisExpression(
            self.alloc(ThisExpression::new(self.span(&id.loc), &self.b)),
          )
        } else {
          JSXElementName::Identifier(self.alloc(self.jsx_identifier(id)))
        }
      },
      jsx::Name::NamespacedName(ns) => {
        JSXElementName::NamespacedName(self.alloc(JSXNamespacedName::new(
          self.span(&ns.loc),
          self.jsx_identifier(&ns.namespace),
          self.jsx_identifier(&ns.name),
          &self.b,
        )))
      },
      jsx::Name::MemberExpression(member) => {
        JSXElementName::MemberExpression(self.alloc(self.jsx_member(member)))
      },
    })
  }

  fn jsx_container(
    &self,
    loc: &Loc,
    container: &jsx::ExpressionContainer<Loc, Loc>,
  ) -> R<JSXExpressionContainer<'a>> {
    let span = self.span(loc);
    let expression = match &container.expression {
      jsx::expression_container::Expression::Expression(e) => {
        let expr = self.expr(e, None)?;
        // oxc refuses an unparenthesized comma expression in JSX.
        if matches!(expr, Expression::SequenceExpression(_)) {
          return unsupported("comma expression in JSX", span.start);
        }
        JSXExpression::from(expr)
      },
      jsx::expression_container::Expression::EmptyExpression => {
        JSXExpression::EmptyExpression(self.alloc(JSXEmptyExpression::new(
          Span::new(span.start + 1, span.end - 1),
          &self.b,
        )))
      },
    };
    Ok(JSXExpressionContainer::new(span, expression, &self.b))
  }

  fn jsx_children(
    &self,
    children: &[jsx::Child<Loc, Loc>],
  ) -> R<oxc_allocator::Vec<'a, JSXChild<'a>>> {
    let mut out = self.vec_with(children.len());
    for child in children {
      out.push(match child {
        jsx::Child::Element { loc, inner } => {
          JSXChild::Element(self.alloc(self.jsx_element(loc, inner)?))
        },
        jsx::Child::Fragment { loc, inner } => {
          JSXChild::Fragment(self.alloc(self.jsx_fragment(loc, inner)?))
        },
        jsx::Child::ExpressionContainer { loc, inner } => {
          JSXChild::ExpressionContainer(self.alloc(self.jsx_container(loc, inner)?))
        },
        jsx::Child::SpreadChild { loc, inner } => {
          let expression = self.expr(&inner.expression, None)?;
          JSXChild::Spread(self.alloc(JSXSpreadChild::new(self.span(loc), expression, &self.b)))
        },
        jsx::Child::Text { loc, inner } => {
          // JSX text keeps its whitespace: the location as is.
          let (start, end) = (self.start(loc), self.end(loc));
          let raw = self.slice(start, end);
          // oxc keeps JSX text as written (entities are not decoded).
          let _ = &inner.value;
          let value = oxc_str::Str::from(raw);
          JSXChild::Text(self.alloc(JSXText::new(
            Span::new(start, end),
            value,
            Some(oxc_str::Str::from(raw)),
            &self.b,
          )))
        },
      });
    }
    Ok(out)
  }

  fn jsx_attribute_string(&self, loc: &Loc, lit: &ast::StringLiteral<Loc>) -> R<StringLiteral<'a>> {
    let span = self.span(loc);
    let raw = self.slice(span.start, span.end);
    let inner = &raw[1..raw.len() - 1];
    // As written (oxc decodes no entities or escapes in JSX strings).
    let _ = &lit.value;
    let value = oxc_str::JSStr::from(inner);
    Ok(StringLiteral::new(
      span,
      value,
      Some(oxc_str::Str::from(raw)),
      &self.b,
    ))
  }

  fn jsx_opening(&self, opening: &jsx::Opening<Loc, Loc>) -> R<JSXOpeningElement<'a>> {
    let name = self.jsx_name(&opening.name)?;
    let mut attributes = self.vec_with(opening.attributes.len());
    for attribute in opening.attributes.iter() {
      attributes.push(match attribute {
        jsx::OpeningAttribute::Attribute(attr) => {
          let name = match &attr.name {
            jsx::attribute::Name::Identifier(id) => {
              JSXAttributeName::Identifier(self.alloc(self.jsx_identifier(id)))
            },
            jsx::attribute::Name::NamespacedName(ns) => {
              JSXAttributeName::NamespacedName(self.alloc(JSXNamespacedName::new(
                self.span(&ns.loc),
                self.jsx_identifier(&ns.namespace),
                self.jsx_identifier(&ns.name),
                &self.b,
              )))
            },
          };
          let value = match &attr.value {
            Some(jsx::attribute::Value::StringLiteral((loc, lit))) => Some(
              JSXAttributeValue::StringLiteral(self.alloc(self.jsx_attribute_string(loc, lit)?)),
            ),
            Some(jsx::attribute::Value::ExpressionContainer((loc, container))) => {
              Some(JSXAttributeValue::ExpressionContainer(
                self.alloc(self.jsx_container(loc, container)?),
              ))
            },
            None => None,
          };
          JSXAttributeItem::Attribute(self.alloc(JSXAttribute::new(
            self.span(&attr.loc),
            name,
            value,
            &self.b,
          )))
        },
        jsx::OpeningAttribute::SpreadAttribute(spread) => {
          let argument = self.expr(&spread.argument, None)?;
          JSXAttributeItem::SpreadAttribute(self.alloc(JSXSpreadAttribute::new(
            self.span(&spread.loc),
            argument,
            &self.b,
          )))
        },
      });
    }
    Ok(JSXOpeningElement::new(
      self.span(&opening.loc),
      name,
      None,
      attributes,
      &self.b,
    ))
  }

  pub(crate) fn jsx_element(
    &self,
    loc: &Loc,
    element: &jsx::Element<Loc, Loc>,
  ) -> R<JSXElement<'a>> {
    crate::depth_check()?;
    let opening = self.jsx_opening(&element.opening_element)?;
    let opening_element = self.alloc(opening);
    let children = self.jsx_children(&element.children.1)?;
    let closing_element = match &element.closing_element {
      Some(closing) => {
        let name = self.jsx_name(&closing.name)?;
        Some(self.alloc(JSXClosingElement::new(
          self.span(&closing.loc),
          name,
          &self.b,
        )))
      },
      None => None,
    };
    let span = self.span(loc);
    let _ = opening_element.span();
    Ok(JSXElement::new(
      span,
      opening_element,
      children,
      closing_element,
      &self.b,
    ))
  }

  pub(crate) fn jsx_fragment(
    &self,
    loc: &Loc,
    fragment: &jsx::Fragment<Loc, Loc>,
  ) -> R<JSXFragment<'a>> {
    crate::depth_check()?;
    let opening_fragment =
      JSXOpeningFragment::new(self.span(&fragment.frag_opening_element), &self.b);
    let children = self.jsx_children(&fragment.frag_children.1)?;
    let closing_fragment =
      JSXClosingFragment::new(self.span(&fragment.frag_closing_element), &self.b);
    Ok(JSXFragment::new(
      self.span(loc),
      opening_fragment,
      children,
      closing_fragment,
      &self.b,
    ))
  }
}
