//! Functions, arrows and classes.

use flow_parser::ast;
use flow_parser::loc::Loc;
use oxc_ast::ast::*;
use oxc_span::{GetSpan, Span};

use crate::{Cx, R, unsupported};

type FFunction = ast::function::Function<Loc, Loc>;

fn element_loc(element: &ast::class::BodyElement<Loc, Loc>) -> &Loc {
  use ast::class::BodyElement as B;
  match element {
    B::Method(m) => &m.loc,
    B::Property(p) => &p.loc,
    B::PrivateField(p) => &p.loc,
    B::StaticBlock(b) => &b.loc,
    B::DeclareMethod(m) => &m.loc,
    B::AbstractMethod(m) => &m.loc,
    B::AbstractProperty(p) => &p.loc,
    B::IndexSignature(i) => &i.loc,
  }
}

impl<'a> Cx<'a, '_> {
  fn params(
    &self,
    params: &ast::function::Params<Loc, Loc>,
    kind: FormalParameterKind,
  ) -> R<FormalParameters<'a>> {
    let mut items = self.vec_with(params.params.len());
    for param in params.params.iter() {
      match param {
        ast::function::Param::RegularParam {
          loc,
          argument,
          default,
        } => {
          let pattern = self.binding(argument)?;
          let initializer = match default {
            Some(default) => Some(self.alloc(self.expr(default, None)?)),
            None => None,
          };
          let own = self.span(loc);
          let end = initializer
            .as_ref()
            .map_or(pattern.span().end, |i| i.span().end);
          items.push(FormalParameter::new(
            Span::new(own.start.min(pattern.span().start), end),
            self.vec(),
            pattern,
            None,
            initializer,
            false,
            None,
            false,
            false,
            &self.b,
          ));
        },
        ast::function::Param::ParamProperty { loc, .. } => {
          return unsupported("parameter properties", self.start(loc));
        },
      }
    }
    let rest = match &params.rest {
      Some(rest) => {
        let element = self.binding_rest(&rest.loc, &rest.argument)?;
        // oxc refuses a comma after a rest parameter (`...x,`).
        if let Some(next) = self.next_sig(element.span.end, self.bytes.len() as u32)
          && self.byte(next) == b','
        {
          return unsupported("comma after a rest parameter", next);
        }
        Some(self.alloc(FormalParameterRest::new(
          element.span,
          self.vec(),
          element,
          None,
          &self.b,
        )))
      },
      None => None,
    };
    Ok(FormalParameters::new(
      self.span(&params.loc),
      kind,
      items,
      rest,
      &self.b,
    ))
  }

  fn function_body(
    &self,
    body: &ast::function::Body<Loc, Loc>,
  ) -> R<oxc_allocator::Box<'a, FunctionBody<'a>>> {
    match body {
      ast::function::Body::BodyBlock((loc, block)) => {
        let (directives, statements) = self.statement_list(&block.body, true)?;
        Ok(self.alloc(FunctionBody::new(
          self.span(loc),
          directives,
          statements,
          &self.b,
        )))
      },
      ast::function::Body::BodyExpression(e) => unsupported("expression body", self.start(e.loc())),
    }
  }

  /// Hooks (`hook useX() {}`) read as functions: the rewrite writes
  /// `function` over `hook`.
  fn check_function(&self, _loc: &Loc, _f: &FFunction) -> R<()> {
    Ok(())
  }

  pub(crate) fn function(&self, loc: &Loc, f: &FFunction, r#type: FunctionType) -> R<Function<'a>> {
    self.check_function(loc, f)?;
    let id = f.id.as_ref().map(|id| self.binding_ident(id));
    self.function_rest(
      self.span(loc),
      f,
      r#type,
      id,
      FormalParameterKind::FormalParameter,
    )
  }

  /// A method's function (object and class methods, getters, setters): from
  /// its parameters.
  pub(crate) fn method_function(&self, loc: &Loc, f: &FFunction) -> R<Function<'a>> {
    self.check_function(loc, f)?;
    self.function_rest(
      self.span(loc),
      f,
      FunctionType::FunctionExpression,
      None,
      FormalParameterKind::UniqueFormalParameters,
    )
  }

  fn function_rest(
    &self,
    span: Span,
    f: &FFunction,
    r#type: FunctionType,
    id: Option<BindingIdentifier<'a>>,
    kind: FormalParameterKind,
  ) -> R<Function<'a>> {
    let outer = self.enter_function(f.async_);
    self.regular_depth.set(self.regular_depth.get() + 1);
    let params = self.params(&f.params, kind);
    let body = params.and_then(|params| Ok((self.alloc(params), self.function_body(&f.body)?)));
    self.regular_depth.set(self.regular_depth.get() - 1);
    self.leave_function(outer);
    let (params, body) = body?;
    Ok(Function::new(
      span,
      r#type,
      id,
      f.generator,
      f.async_,
      false,
      None,
      None,
      params,
      None,
      Some(body),
      &self.b,
    ))
  }

  pub(crate) fn arrow(&self, loc: &Loc, f: &FFunction) -> R<ArrowFunctionExpression<'a>> {
    self.check_function(loc, f)?;
    // `async<T>\n(x) => x` reads `async   \n(x) => x`, which oxc refuses.
    if f.async_ {
      let start = self.start(loc);
      if let Some(next) = self.next_sig(start + 5, self.bytes.len() as u32)
        && self.text[start as usize + 5..next as usize]
          .contains(['\n', '\r', '\u{2028}', '\u{2029}'])
      {
        return unsupported("line break after async", next);
      }
    }
    let outer = self.enter_function(f.async_);
    let converted = (|| {
      let params = self.params(&f.params, FormalParameterKind::ArrowFormalParameters)?;
      let params = self.alloc(params);
      let body = match &f.body {
        ast::function::Body::BodyExpression(e) => ArrowFunctionBody::from(self.expr(e, None)?),
        block => ArrowFunctionBody::FunctionBody(self.function_body(block)?),
      };
      Ok((params, body))
    })();
    self.leave_function(outer);
    let (params, body) = converted?;
    let own = self.span(loc);
    let span = Span::new(own.start, own.end.max(body.span().end));
    Ok(ArrowFunctionExpression::new(
      span, f.async_, None, params, None, body, &self.b,
    ))
  }

  /// A component declaration as the function the rewrite makes of it:
  /// `component C(a: T, 'b' as b, ...r: R) renders X {}` reads as
  /// `function  C(a   ,          b, ...r   )            {}`.
  pub(crate) fn component(
    &self,
    loc: &Loc,
    component: &ast::statement::ComponentDeclaration<Loc, Loc>,
  ) -> R<Function<'a>> {
    let Some(block) = &component.body else {
      return unsupported("component without a body", self.start(loc));
    };
    let span = self.span(loc);
    if self.slice(span.start, (span.start + 9).min(self.text.len() as u32)) != "function " {
      return unsupported("component in this form", span.start);
    }
    let id = self.binding_ident(&component.id);
    let outer = self.enter_function(false);
    self.regular_depth.set(self.regular_depth.get() + 1);
    let converted = self.component_rest(component, block);
    self.regular_depth.set(self.regular_depth.get() - 1);
    self.leave_function(outer);
    let (formal, body) = converted?;
    Ok(Function::new(
      span,
      FunctionType::FunctionDeclaration,
      Some(id),
      false,
      false,
      false,
      None,
      None,
      self.alloc(formal),
      None,
      Some(body),
      &self.b,
    ))
  }

  fn enter_function(&self, r#async: bool) -> (bool, bool) {
    self.fn_depth.set(self.fn_depth.get() + 1);
    (
      self.in_async.replace(r#async),
      self.class_init.replace(false),
    )
  }

  fn leave_function(&self, (outer_async, outer_class_init): (bool, bool)) {
    self.fn_depth.set(self.fn_depth.get() - 1);
    self.in_async.set(outer_async);
    self.class_init.set(outer_class_init);
  }

  /// Runs `f` for a class field initializer or static block, where oxc
  /// refuses `return`, `yield` and `await` of the enclosing function.
  fn in_class_init<T>(&self, f: impl FnOnce() -> R<T>) -> R<T> {
    let outer = self.class_init.replace(true);
    let result = f();
    self.class_init.set(outer);
    result
  }

  fn component_rest(
    &self,
    component: &ast::statement::ComponentDeclaration<Loc, Loc>,
    block: &(Loc, ast::statement::Block<Loc, Loc>),
  ) -> R<(
    FormalParameters<'a>,
    oxc_allocator::Box<'a, FunctionBody<'a>>,
  )> {
    let params = &component.params;
    let mut items = self.vec_with(params.params.len());
    for param in params.params.iter() {
      let pattern = self.binding(&param.local)?;
      let initializer = match &param.default {
        Some(default) => Some(self.alloc(self.expr(default, None)?)),
        None => None,
      };
      let end = initializer
        .as_ref()
        .map_or(pattern.span().end, |i| i.span().end);
      items.push(FormalParameter::new(
        Span::new(pattern.span().start, end),
        self.vec(),
        pattern,
        None,
        initializer,
        false,
        None,
        false,
        false,
        &self.b,
      ));
    }
    let rest = match &params.rest {
      Some(rest) => {
        let element = self.binding_rest(&rest.loc, &rest.argument)?;
        // oxc refuses a comma after a rest parameter (`...x,`).
        if let Some(next) = self.next_sig(element.span.end, self.bytes.len() as u32)
          && self.byte(next) == b','
        {
          return unsupported("comma after a rest parameter", next);
        }
        Some(self.alloc(FormalParameterRest::new(
          element.span,
          self.vec(),
          element,
          None,
          &self.b,
        )))
      },
      None => None,
    };
    let formal = FormalParameters::new(
      self.span(&params.loc),
      FormalParameterKind::FormalParameter,
      items,
      rest,
      &self.b,
    );
    let (directives, statements) = self.statement_list(&block.1.body, true)?;
    let body = self.alloc(FunctionBody::new(
      self.span(&block.0),
      directives,
      statements,
      &self.b,
    ));
    Ok((formal, body))
  }

  fn decorators(
    &self,
    decorators: &[ast::class::Decorator<Loc, Loc>],
  ) -> R<oxc_allocator::Vec<'a, Decorator<'a>>> {
    let mut out = self.vec_with(decorators.len());
    for decorator in decorators {
      let expression = self.expr(&decorator.expression, None)?;
      out.push(Decorator::new(
        self.span(&decorator.loc),
        expression,
        &self.b,
      ));
    }
    Ok(out)
  }

  pub(crate) fn class(
    &self,
    loc: &Loc,
    class: &ast::class::Class<Loc, Loc>,
    r#type: ClassType,
  ) -> R<Class<'a>> {
    use ast::class::BodyElement as B;
    if class.abstract_ {
      return unsupported("abstract classes", self.start(loc));
    }
    let decorators = self.decorators(&class.class_decorators)?;
    let id = class.id.as_ref().map(|id| self.binding_ident(id));
    let heritage = match &class.extends {
      Some(extends) => Some(ClassHeritage::new(
        self.expr(&extends.expr, None)?,
        None,
        &self.b,
      )),
      None => None,
    };
    let mut body = self.vec_with(class.body.body.len());
    for element in class.body.body.iter() {
      match element {
        B::Method(method) => {
          if method.ts_accessibility.is_some() || method.override_ {
            return unsupported("TypeScript class members", self.start(&method.loc));
          }
          let decorators = self.decorators(&method.decorators)?;
          let (key, computed) = self.property_key(&method.key)?;
          let value = self.method_function(&method.value.0, &method.value.1)?;
          let kind = match method.kind {
            ast::class::MethodKind::Constructor => MethodDefinitionKind::Constructor,
            ast::class::MethodKind::Method => MethodDefinitionKind::Method,
            ast::class::MethodKind::Get => MethodDefinitionKind::Get,
            ast::class::MethodKind::Set => MethodDefinitionKind::Set,
          };
          let own = self.span(&method.loc);
          let span = Span::new(own.start, own.end.max(value.span.end));
          body.push(ClassElement::MethodDefinition(self.alloc(
            MethodDefinition::new(
              span,
              MethodDefinitionType::MethodDefinition,
              decorators,
              key,
              self.alloc(value),
              kind,
              computed,
              method.static_,
              false,
              false,
              None,
              &self.b,
            ),
          )));
        },
        B::Property(prop) => {
          let value = match &prop.value {
            ast::class::property::Value::Declared => {
              self.class_semicolon(&prop.loc, &mut body);
              continue;
            },
            ast::class::property::Value::Uninitialized => None,
            ast::class::property::Value::Initialized(e) => Some(e),
          };
          if prop.ts_accessibility.is_some() || prop.override_ || prop.definite {
            return unsupported("TypeScript class members", self.start(&prop.loc));
          }
          let decorators = self.decorators(&prop.decorators)?;
          let (key, computed) = self.property_key(&prop.key)?;
          let element =
            self.property_definition(&prop.loc, decorators, key, computed, value, prop.static_)?;
          body.push(element);
        },
        B::PrivateField(prop) => {
          let value = match &prop.value {
            ast::class::property::Value::Declared => {
              self.class_semicolon(&prop.loc, &mut body);
              continue;
            },
            ast::class::property::Value::Uninitialized => None,
            ast::class::property::Value::Initialized(e) => Some(e),
          };
          if prop.ts_accessibility.is_some() || prop.override_ || prop.definite {
            return unsupported("TypeScript class members", self.start(&prop.loc));
          }
          let decorators = self.decorators(&prop.decorators)?;
          let key = PropertyKey::PrivateIdentifier(self.alloc(self.private_name(&prop.key)?));
          let element =
            self.property_definition(&prop.loc, decorators, key, false, value, prop.static_)?;
          body.push(element);
        },
        B::StaticBlock(block) => {
          let (_, statements) = self.in_class_init(|| self.statement_list(&block.body, false))?;
          body.push(ClassElement::StaticBlock(self.alloc(StaticBlock::new(
            self.span(&block.loc),
            statements,
            &self.b,
          ))));
        },
        B::DeclareMethod(_) | B::IndexSignature(_) => {
          self.class_semicolon(element_loc(element), &mut body)
        },
        B::AbstractMethod(m) => return unsupported("abstract methods", self.start(&m.loc)),
        B::AbstractProperty(p) => return unsupported("abstract properties", self.start(&p.loc)),
      }
    }
    self.check_member_boundaries(&class.body.loc, &body)?;
    let body = self.alloc(ClassBody::new(self.span(&class.body.loc), body, &self.b));
    // A class starts at its first decorator.
    let own = self.span(loc);
    // (Decorators before `export` belong to the export; oxc refuses them on
    // both sides of it.)
    let export = match decorators.first() {
      Some(first) if first.span.start < own.start => {
        let skip: Vec<Span> = decorators.iter().map(|d| d.span).collect();
        self.keyword_between("export", first.span.start, own.start, &skip)
      },
      _ => None,
    };
    let after_export = |d: &Decorator<'a>| export.is_none_or(|at| d.span.start > at);
    if decorators.iter().any(|d| !after_export(d)) && decorators.iter().any(|d| after_export(d)) {
      return unsupported("decorators before and after export", own.start);
    }
    let start = decorators
      .iter()
      .find(|d| d.span.start < own.start && after_export(d))
      .map_or(own.start, |d| d.span.start);
    Ok(Class::new(
      Span::new(start, own.end),
      r#type,
      decorators,
      id,
      None,
      heritage,
      self.vec(),
      body,
      false,
      false,
      &self.b,
    ))
  }

  /// Refuses class members oxc would read otherwise: a field with no `;`
  /// that the next member continues or follows on the same line (`x: T y`
  /// reads `x    y`), and a decorated static block (Flow drops the
  /// decorators; oxc refuses them).
  fn check_member_boundaries(&self, body_loc: &Loc, elements: &[ClassElement<'a>]) -> R<()> {
    let body = self.span(body_loc);
    let close = body.end.saturating_sub(1);
    let mut previous_end = body.start + 1;
    for element in elements {
      let span = element.span();
      if let ClassElement::StaticBlock(_) = element
        && (self.byte(span.start) == b'@'
          || self
            .keyword_between("@", previous_end, span.start, &[])
            .is_some())
      {
        return unsupported("decorated static block", span.start);
      }
      previous_end = previous_end.max(span.end);
      let (has_value, key) = match element {
        ClassElement::PropertyDefinition(prop) => {
          (prop.value.is_some(), (!prop.computed).then_some(&prop.key))
        },
        ClassElement::AccessorProperty(prop) => {
          (prop.value.is_some(), (!prop.computed).then_some(&prop.key))
        },
        _ => continue,
      };
      // A field named like a modifier (`static: T` reads `static   `) takes
      // the next member as what it modifies.
      let modifier_name = !has_value
        && matches!(key, Some(PropertyKey::StaticIdentifier(id))
          if matches!(id.name.as_str(), "static" | "get" | "set" | "async" | "accessor"));
      if self.byte(span.end.saturating_sub(1)) == b';' {
        continue;
      }
      let Some(next) = self.next_sig(span.end, close + 1) else {
        continue;
      };
      if next == close || self.byte(next) == b';' {
        continue;
      }
      if modifier_name {
        return unsupported("class field named like a modifier", span.start);
      }
      let line_break =
        self.text[span.end as usize..next as usize].contains(['\n', '\r', '\u{2028}', '\u{2029}']);
      // A field with no value continues only into a method or a value.
      let continues = if !has_value {
        matches!(self.byte(next), b'(' | b'=' | b'<')
      } else {
        self.continues_expression(next)
      };
      if !line_break || continues {
        return unsupported("class field boundary", next);
      }
    }
    Ok(())
  }

  /// Whether the token at `next` would continue an expression before it.
  fn continues_expression(&self, next: u32) -> bool {
    matches!(
      self.byte(next),
      b'('
        | b'['
        | b'`'
        | b'+'
        | b'-'
        | b'*'
        | b'/'
        | b'%'
        | b'<'
        | b'>'
        | b'='
        | b'!'
        | b'&'
        | b'|'
        | b'^'
        | b'?'
        | b','
        | b'.'
        | b':'
    ) || {
      let rest = &self.text[next as usize..];
      rest.starts_with("in")
        && !rest[2..].starts_with(|c: char| c.is_alphanumeric() || c == '_' || c == '$')
        || rest.starts_with("instanceof")
    }
  }

  /// A `;` the rewrite left in a blanked class member ends the field before
  /// it when that field has none (oxc reads it as the field's); otherwise
  /// oxc skips it.
  fn class_semicolon(&self, loc: &Loc, body: &mut oxc_allocator::Vec<'a, ClassElement<'a>>) {
    let (start, end) = (self.start(loc), self.end(loc));
    let Some(at) = self
      .next_sig(start, end)
      .filter(|&at| self.byte(at) == b';')
    else {
      return;
    };
    if let Some(ClassElement::PropertyDefinition(prop)) = body.last_mut()
      && prop.span.end <= at
      && self.byte(prop.span.end - 1) != b';'
      && self.next_sig(prop.span.end, at + 1) == Some(at)
    {
      prop.span.end = at + 1;
    }
  }

  fn property_definition(
    &self,
    loc: &Loc,
    decorators: oxc_allocator::Vec<'a, Decorator<'a>>,
    key: PropertyKey<'a>,
    computed: bool,
    value: Option<&crate::expr::FExpr>,
    r#static: bool,
  ) -> R<ClassElement<'a>> {
    let value = match value {
      Some(e) => Some(self.in_class_init(|| self.expr(e, None))?),
      None => None,
    };
    Ok(ClassElement::PropertyDefinition(self.alloc(
      PropertyDefinition::new(
        self.span(loc),
        PropertyDefinitionType::PropertyDefinition,
        decorators,
        key,
        None,
        value,
        computed,
        r#static,
        false,
        false,
        false,
        false,
        false,
        None,
        &self.b,
      ),
    )))
  }
}
