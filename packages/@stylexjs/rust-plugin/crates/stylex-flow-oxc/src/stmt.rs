//! Statements.

use flow_parser::ast;
use flow_parser::ast::statement::StatementInner as S;
use flow_parser::loc::Loc;
use oxc_allocator::Vec as ArenaVec;
use oxc_ast::ast::*;
use oxc_span::{GetSpan, Span};

use crate::{Cx, R, unsupported};

type FStmt = ast::statement::Statement<Loc, Loc>;

/// Whether `stmt` is Flow-only and blanked whole by the rewrite (its `;`s,
/// if any, are what oxc sees).
pub(crate) fn is_blanked_statement(stmt: &FStmt) -> bool {
  match &**stmt {
    S::TypeAlias { .. }
    | S::OpaqueType { .. }
    | S::InterfaceDeclaration { .. }
    | S::DeclareClass { .. }
    | S::DeclareComponent { .. }
    | S::DeclareEnum { .. }
    | S::DeclareExportDeclaration { .. }
    | S::DeclareFunction { .. }
    | S::DeclareInterface { .. }
    | S::DeclareModule { .. }
    | S::DeclareModuleExports { .. }
    | S::DeclareNamespace { .. }
    | S::DeclareTypeAlias { .. }
    | S::DeclareOpaqueType { .. }
    | S::DeclareVariable { .. } => true,
    S::ExportNamedDeclaration { inner, .. } => {
      inner.export_kind == ast::statement::ExportKind::ExportType
        || inner.declaration.as_ref().is_some_and(is_type_declaration)
    },
    S::ComponentDeclaration { inner, .. } => inner.body.is_none(),
    _ => false,
  }
}

fn is_type_declaration(stmt: &FStmt) -> bool {
  matches!(
    &**stmt,
    S::TypeAlias { .. } | S::OpaqueType { .. } | S::InterfaceDeclaration { .. }
  )
}

/// Ends a compound statement no earlier than its last statement.
fn extend_to_body(stmt: &mut Statement<'_>) {
  fn extend(span: &mut Span, end: u32) {
    span.end = span.end.max(end);
  }
  match stmt {
    Statement::IfStatement(s) => {
      let end = s.alternate.as_ref().unwrap_or(&s.consequent).span().end;
      extend(&mut s.span, end);
    },
    Statement::WhileStatement(s) => {
      let end = s.body.span().end;
      extend(&mut s.span, end);
    },
    Statement::WithStatement(s) => {
      let end = s.body.span().end;
      extend(&mut s.span, end);
    },
    Statement::ForStatement(s) => {
      let end = s.body.span().end;
      extend(&mut s.span, end);
    },
    Statement::ForInStatement(s) => {
      let end = s.body.span().end;
      extend(&mut s.span, end);
    },
    Statement::ForOfStatement(s) => {
      let end = s.body.span().end;
      extend(&mut s.span, end);
    },
    Statement::LabeledStatement(s) => {
      let end = s.body.span().end;
      extend(&mut s.span, end);
    },
    _ => {},
  }
}

impl<'a> Cx<'a, '_> {
  /// The `;`s the rewrite left in a blanked range, as the empty statements
  /// oxc reads.
  pub(crate) fn blanked_semicolons(
    &self,
    start: u32,
    end: u32,
    out: &mut ArenaVec<'a, Statement<'a>>,
  ) {
    let mut i = start;
    while let Some(at) = self.next_sig(i, end) {
      if self.byte(at) == b';' {
        out.push(Statement::EmptyStatement(
          self.alloc(EmptyStatement::new(Span::new(at, at + 1), &self.b)),
        ));
      }
      i = at + 1;
    }
  }

  /// Extends `stmt` over the `;` at `at` when oxc would read it as the end
  /// of `stmt`: a statement that takes an optional `;` and has none, with
  /// only trivia before `at`.
  pub(crate) fn absorb_semicolon(&self, stmt: &mut Statement<'a>, at: u32) -> bool {
    fn take<'a>(cx: &Cx<'a, '_>, span: &mut Span, at: u32) -> bool {
      if span.end > at
        || cx.byte(span.end.saturating_sub(1)) == b';'
        || cx.next_sig(span.end, at + 1) != Some(at)
      {
        return false;
      }
      span.end = at + 1;
      true
    }
    match stmt {
      Statement::ExpressionStatement(s) => take(self, &mut s.span, at),
      Statement::VariableDeclaration(s) => take(self, &mut s.span, at),
      Statement::ReturnStatement(s) => take(self, &mut s.span, at),
      Statement::ThrowStatement(s) => take(self, &mut s.span, at),
      Statement::BreakStatement(s) => take(self, &mut s.span, at),
      Statement::ContinueStatement(s) => take(self, &mut s.span, at),
      Statement::DebuggerStatement(s) => take(self, &mut s.span, at),
      Statement::DoWhileStatement(s) => take(self, &mut s.span, at),
      Statement::ImportDeclaration(s) => take(self, &mut s.span, at),
      Statement::ExportNamedDeclaration(s) => take(self, &mut s.span, at),
      Statement::ExportFromDeclaration(s) => take(self, &mut s.span, at),
      Statement::ExportAllDeclaration(s) => take(self, &mut s.span, at),
      Statement::ExportDefaultDeclaration(s) => {
        !matches!(
          s.declaration,
          ExportDefaultDeclarationKind::FunctionDeclaration(_)
            | ExportDefaultDeclarationKind::ClassDeclaration(_)
        ) && take(self, &mut s.span, at)
      },
      Statement::ExportDeclaration(s) => {
        // The declaration takes the `;`, and the export ends with it.
        let s = &mut **s;
        match &mut s.declaration {
          Declaration::VariableDeclaration(decl) => {
            (decl.span.end == at + 1 || take(self, &mut decl.span, at)) && {
              s.span.end = at + 1;
              true
            }
          },
          _ => false,
        }
      },
      Statement::IfStatement(s) => {
        let s = &mut **s;
        let last = match &mut s.alternate {
          Some(alternate) => alternate,
          None => &mut s.consequent,
        };
        self.absorb_semicolon(last, at) && {
          s.span.end = at + 1;
          true
        }
      },
      Statement::WhileStatement(s) => {
        self.absorb_semicolon(&mut s.body, at) && {
          s.span.end = at + 1;
          true
        }
      },
      Statement::WithStatement(s) => {
        self.absorb_semicolon(&mut s.body, at) && {
          s.span.end = at + 1;
          true
        }
      },
      Statement::ForStatement(s) => {
        self.absorb_semicolon(&mut s.body, at) && {
          s.span.end = at + 1;
          true
        }
      },
      Statement::ForInStatement(s) => {
        self.absorb_semicolon(&mut s.body, at) && {
          s.span.end = at + 1;
          true
        }
      },
      Statement::ForOfStatement(s) => {
        self.absorb_semicolon(&mut s.body, at) && {
          s.span.end = at + 1;
          true
        }
      },
      Statement::LabeledStatement(s) => {
        self.absorb_semicolon(&mut s.body, at) && {
          s.span.end = at + 1;
          true
        }
      },
      _ => false,
    }
  }

  /// A statement list. `directives`: a program or function body, where
  /// leading string statements are directives (oxc's rule).
  pub(crate) fn statement_list(
    &self,
    stmts: &[FStmt],
    directives: bool,
  ) -> R<(ArenaVec<'a, Directive<'a>>, ArenaVec<'a, Statement<'a>>)> {
    let mut body = self.vec_with(stmts.len());
    for stmt in stmts {
      if is_blanked_statement(stmt) {
        let loc = stmt.loc();
        let (start, end) = (self.start(loc), self.end(loc));
        // A `;` the rewrite left ends the statement before, when that one
        // has none of its own (oxc reads it as that statement's).
        let mut from = start;
        if let Some(at) = self
          .next_sig(start, end)
          .filter(|&at| self.byte(at) == b';')
          && let Some(last) = body.last_mut()
          && self.absorb_semicolon(last, at)
        {
          from = at + 1;
        }
        self.blanked_semicolons(from, end, &mut body);
        continue;
      }
      // `enum E {};` reads as `let E=[];`: the declaration takes the `;`.
      if let S::Empty { loc, .. } = &**stmt {
        let at = self.start(loc);
        if let Some(last) = body.last_mut()
          && matches!(
            last,
            Statement::VariableDeclaration(_) | Statement::ExportDeclaration(_)
          )
          && self.absorb_semicolon(last, at)
        {
          continue;
        }
      }
      body.push(self.statement(stmt)?);
    }
    let mut list = self.vec();
    if directives {
      let mut taken = 0;
      for stmt in body.iter() {
        match stmt {
          Statement::ExpressionStatement(expr)
            if matches!(&expr.expression, Expression::StringLiteral(string)
              if expr.span.start == string.span.start) =>
          {
            taken += 1
          },
          _ => break,
        }
      }
      if taken > 0 {
        let mut rest = self.vec_with(body.len() - taken);
        for (index, stmt) in body.into_iter().enumerate() {
          if index >= taken {
            rest.push(stmt);
            continue;
          }
          let Statement::ExpressionStatement(expr) = stmt else {
            unreachable!()
          };
          let ExpressionStatement {
            span, expression, ..
          } = expr.unbox();
          let Expression::StringLiteral(string) = expression else {
            unreachable!()
          };
          let string = string.unbox();
          let raw = self.slice(string.span.start + 1, string.span.end - 1);
          list.push(Directive::new(
            span,
            string,
            oxc_str::Str::from(raw),
            &self.b,
          ));
        }
        return Ok((list, rest));
      }
    }
    Ok((list, body))
  }

  fn block_body(
    &self,
    loc: &Loc,
    block: &ast::statement::Block<Loc, Loc>,
  ) -> R<BlockStatement<'a>> {
    let (_, body) = self.statement_list(&block.body, false)?;
    Ok(BlockStatement::new(self.span(loc), body, &self.b))
  }

  pub(crate) fn block(
    &self,
    block: &(Loc, ast::statement::Block<Loc, Loc>),
  ) -> R<oxc_allocator::Box<'a, BlockStatement<'a>>> {
    let block = self.block_body(&block.0, &block.1)?;
    Ok(self.alloc(block))
  }

  /// The position of the `(` after a keyword starting at `start`.
  fn open_after(&self, start: u32, keyword: u32) -> Option<u32> {
    self
      .next_sig(start + keyword, self.bytes.len() as u32)
      .filter(|&at| self.byte(at) == b'(')
  }

  pub(crate) fn statement(&self, stmt: &FStmt) -> R<Statement<'a>> {
    let mut out = self.statement_node(stmt)?;
    // A body that took a written `;` ends past the statement's own span.
    extend_to_body(&mut out);
    // A `;` written after a cast in the statement ends it (`x = a as T\n(b)`
    // reads `x = a ;\n(b)`).
    if !self.written.is_empty() {
      let end = self.end(stmt.loc());
      if let Some(at) = self.next_sig(out.span().end, end)
        && self.is_written(at)
      {
        self.absorb_semicolon(&mut out, at);
      }
    }
    Ok(out)
  }

  fn statement_node(&self, stmt: &FStmt) -> R<Statement<'a>> {
    Ok(match &**stmt {
      S::Block { loc, inner } => {
        let block = self.block_body(loc, inner)?;
        Statement::BlockStatement(self.alloc(block))
      },
      S::Break { loc, inner } => Statement::BreakStatement(self.alloc(BreakStatement::new(
        self.span(loc),
        inner.label.as_ref().map(|l| self.label(l)),
        &self.b,
      ))),
      S::Continue { loc, inner } => {
        Statement::ContinueStatement(self.alloc(ContinueStatement::new(
          self.span(loc),
          inner.label.as_ref().map(|l| self.label(l)),
          &self.b,
        )))
      },
      S::Debugger { loc, .. } => {
        Statement::DebuggerStatement(self.alloc(DebuggerStatement::new(self.span(loc), &self.b)))
      },
      S::Empty { loc, .. } => {
        Statement::EmptyStatement(self.alloc(EmptyStatement::new(self.span(loc), &self.b)))
      },
      S::ClassDeclaration { loc, inner } => {
        let class = self.class(loc, inner, ClassType::ClassDeclaration)?;
        Statement::ClassDeclaration(self.alloc(class))
      },
      S::FunctionDeclaration { loc, inner } => {
        let function = self.function(loc, inner, FunctionType::FunctionDeclaration)?;
        Statement::FunctionDeclaration(self.alloc(function))
      },
      S::VariableDeclaration { loc, inner } => {
        let decl = self.variable_declaration(loc, inner)?;
        Statement::VariableDeclaration(self.alloc(decl))
      },
      S::Expression { loc, inner } => {
        let expression = self.expr(&inner.expression, None)?;
        Statement::ExpressionStatement(self.alloc(ExpressionStatement::new(
          self.span(loc),
          expression,
          &self.b,
        )))
      },
      S::If { loc, inner } => {
        let start = self.start(loc);
        let open = self.open_after(start, 2);
        let test = self.expr(&inner.test, open)?;
        let consequent = self.statement(&inner.consequent)?;
        let alternate = match &inner.alternate {
          Some(alternate) => Some(self.statement(&alternate.body)?),
          None => None,
        };
        Statement::IfStatement(self.alloc(IfStatement::new(
          self.span(loc),
          test,
          consequent,
          alternate,
          &self.b,
        )))
      },
      S::While { loc, inner } => {
        let open = self.open_after(self.start(loc), 5);
        let test = self.expr(&inner.test, open)?;
        let body = self.statement(&inner.body)?;
        Statement::WhileStatement(self.alloc(WhileStatement::new(
          self.span(loc),
          test,
          body,
          &self.b,
        )))
      },
      S::DoWhile { loc, inner } => {
        let body = self.statement(&inner.body)?;
        // `while (` after the body.
        let len = self.bytes.len() as u32;
        let open = self
          .next_sig(body.span().end, len)
          .and_then(|w| self.open_after(w, 5));
        let test = self.expr(&inner.test, open)?;
        Statement::DoWhileStatement(self.alloc(DoWhileStatement::new(
          self.span(loc),
          body,
          test,
          &self.b,
        )))
      },
      S::With { loc, inner } => {
        let open = self.open_after(self.start(loc), 4);
        let object = self.expr(&inner.object, open)?;
        let body = self.statement(&inner.body)?;
        Statement::WithStatement(self.alloc(WithStatement::new(
          self.span(loc),
          object,
          body,
          &self.b,
        )))
      },
      S::Labeled { loc, inner } => {
        let label = self.label(&inner.label);
        let body = self.statement(&inner.body)?;
        Statement::LabeledStatement(self.alloc(LabeledStatement::new(
          self.span(loc),
          label,
          body,
          &self.b,
        )))
      },
      S::Return { loc, inner } => {
        self.check_class_init("return in a class static block", self.start(loc))?;
        let argument = match &inner.argument {
          Some(arg) => Some(self.expr(arg, None)?),
          None => None,
        };
        Statement::ReturnStatement(self.alloc(ReturnStatement::new(
          self.span(loc),
          argument,
          &self.b,
        )))
      },
      S::Throw { loc, inner } => {
        let argument = self.expr(&inner.argument, None)?;
        Statement::ThrowStatement(self.alloc(ThrowStatement::new(
          self.span(loc),
          argument,
          &self.b,
        )))
      },
      S::Switch { loc, inner } => {
        let open = self.open_after(self.start(loc), 6);
        let discriminant = self.expr(&inner.discriminant, open)?;
        let mut cases = self.vec_with(inner.cases.len());
        for case in inner.cases.iter() {
          let test = match &case.test {
            Some(test) => Some(self.expr(test, None)?),
            None => None,
          };
          let (_, consequent) = self.statement_list(&case.consequent, false)?;
          cases.push(SwitchCase::new(
            self.span(&case.loc),
            test,
            consequent,
            &self.b,
          ));
        }
        Statement::SwitchStatement(self.alloc(SwitchStatement::new(
          self.span(loc),
          discriminant,
          cases,
          &self.b,
        )))
      },
      S::Try { loc, inner } => {
        let block = self.block(&inner.block)?;
        let handler = match &inner.handler {
          Some(handler) => {
            let param = match &handler.param {
              Some(pattern) => {
                let binding = self.binding(pattern)?;
                Some(CatchParameter::new(binding.span(), binding, None, &self.b))
              },
              None => None,
            };
            let body = self.block(&handler.body)?;
            Some(self.alloc(CatchClause::new(
              self.span(&handler.loc),
              param,
              body,
              &self.b,
            )))
          },
          None => None,
        };
        let finalizer = match &inner.finalizer {
          Some(block) => Some(self.block(block)?),
          None => None,
        };
        Statement::TryStatement(self.alloc(TryStatement::new(
          self.span(loc),
          block,
          handler,
          finalizer,
          &self.b,
        )))
      },
      S::For { loc, inner } => {
        let init = match &inner.init {
          Some(ast::statement::for_::Init::InitDeclaration((dloc, decl))) => {
            let decl = self.variable_declaration(dloc, decl)?;
            Some(ForStatementInit::VariableDeclaration(self.alloc(decl)))
          },
          Some(ast::statement::for_::Init::InitExpression(expr)) => {
            Some(ForStatementInit::from(self.expr(expr, None)?))
          },
          None => None,
        };
        let test = match &inner.test {
          Some(e) => Some(self.expr(e, None)?),
          None => None,
        };
        let update = match &inner.update {
          Some(e) => Some(self.expr(e, None)?),
          None => None,
        };
        let body = self.statement(&inner.body)?;
        Statement::ForStatement(self.alloc(ForStatement::new(
          self.span(loc),
          init,
          test,
          update,
          body,
          &self.b,
        )))
      },
      S::ForIn { loc, inner } => {
        let left = match &inner.left {
          ast::statement::for_in::Left::LeftDeclaration((dloc, decl)) => {
            let decl = self.variable_declaration(dloc, decl)?;
            ForStatementLeft::VariableDeclaration(self.alloc(decl))
          },
          ast::statement::for_in::Left::LeftPattern(pattern) => {
            ForStatementLeft::from(self.assign_target(pattern)?)
          },
        };
        let right = self.expr(&inner.right, None)?;
        let body = self.statement(&inner.body)?;
        Statement::ForInStatement(self.alloc(ForInStatement::new(
          self.span(loc),
          left,
          right,
          body,
          &self.b,
        )))
      },
      S::ForOf { loc, inner } => {
        if inner.await_ {
          self.check_class_init("await in a class initializer", self.start(loc))?;
        }
        let left = match &inner.left {
          ast::statement::for_of::Left::LeftDeclaration((dloc, decl)) => {
            let decl = self.variable_declaration(dloc, decl)?;
            ForStatementLeft::VariableDeclaration(self.alloc(decl))
          },
          ast::statement::for_of::Left::LeftPattern(pattern) => {
            ForStatementLeft::from(self.assign_target(pattern)?)
          },
        };
        let right = self.expr(&inner.right, None)?;
        let body = self.statement(&inner.body)?;
        Statement::ForOfStatement(self.alloc(ForOfStatement::new(
          self.span(loc),
          inner.await_,
          left,
          right,
          body,
          &self.b,
        )))
      },
      S::ImportDeclaration { loc, inner } => self.import_declaration(loc, inner)?,
      S::ExportNamedDeclaration { loc, inner } => self.export_named(loc, inner)?,
      S::ExportDefaultDeclaration { loc, inner } => self.export_default(loc, inner)?,
      S::EnumDeclaration { loc, inner } => {
        let decl = self.enum_declaration(loc, inner)?;
        Statement::VariableDeclaration(self.alloc(decl))
      },
      S::ComponentDeclaration { loc, inner } => {
        let function = self.component(loc, inner)?;
        Statement::FunctionDeclaration(self.alloc(function))
      },
      S::Match { loc, .. } => match self.take_match(loc)? {
        crate::subparse::Parsed::Statement(s) => s,
        crate::subparse::Parsed::Expression(_) => return unsupported("match", self.start(loc)),
      },
      _ if is_blanked_statement(stmt) => {
        // Outside a statement list the rewrite keeps one `;`.
        let loc = stmt.loc();
        let mut out = self.vec();
        self.blanked_semicolons(self.start(loc), self.end(loc), &mut out);
        if out.len() != 1 {
          return unsupported("blanked statement outside a list", self.start(loc));
        }
        out.pop().unwrap()
      },
      _ => return unsupported("statement kind", self.start(stmt.loc())),
    })
  }

  /// An enum as the declaration the rewrite makes of it: `enum E {A = 'a',
  /// B}` reads as `let  E=[    'a',  ]` (or `let E=0` with no members).
  pub(crate) fn enum_declaration(
    &self,
    loc: &Loc,
    decl: &ast::statement::EnumDeclaration<Loc, Loc>,
  ) -> R<VariableDeclaration<'a>> {
    use ast::statement::enum_declaration::Member as M;
    let start = self.start(loc);
    let end = self.end(loc);
    if self.slice(start, (start + 3).min(end)) != "let" {
      return unsupported("enum in this form", start);
    }
    let id = self.binding_ident(&decl.id);
    let Some(eq) = self
      .next_sig(id.span.end, end)
      .filter(|&at| self.byte(at) == b'=')
    else {
      return unsupported("enum in this form", start);
    };
    let Some(open) = self.next_sig(eq + 1, end) else {
      return unsupported("enum in this form", start);
    };
    let init = match self.byte(open) {
      b'0' => Expression::NumericLiteral(self.alloc(NumericLiteral::new(
        Span::new(open, open + 1),
        0.0,
        Some(oxc_str::Str::from(self.slice(open, open + 1))),
        NumberBase::Decimal,
        &self.b,
      ))),
      b'[' => {
        // The initializers, in order, then oxc's reading of the commas
        // between them.
        let mut inits: Vec<Expression<'a>> = Vec::new();
        for member in decl.body.members.iter() {
          let init = match member {
            M::BooleanMember(m) => Expression::BooleanLiteral(self.alloc(BooleanLiteral::new(
              self.span(&m.init.0),
              m.init.1.value,
              &self.b,
            ))),
            M::NumberMember(m) => self.signed_literal(&m.init.0, |span| {
              Ok(Expression::NumericLiteral(
                self.alloc(self.number_at(span, m.init.1.value)?),
              ))
            })?,
            M::StringMember(m) => {
              Expression::StringLiteral(self.alloc(self.string_literal(&m.init.0, &m.init.1)?))
            },
            M::BigIntMember(m) => self.signed_literal(&m.init.0, |span| {
              Ok(Expression::BigIntLiteral(self.alloc(self.bigint_at(span)?)))
            })?,
            M::DefaultedMember(_) => continue,
          };
          inits.push(init);
        }
        let mut elements = self.vec_with(inits.len());
        let mut inits = inits.into_iter().peekable();
        let mut cursor = open + 1;
        let close = loop {
          let Some(at) = self.next_sig(cursor, end) else {
            return unsupported("enum in this form", start);
          };
          match self.byte(at) {
            b']' => break at,
            b',' => {
              elements.push(ArrayExpressionElement::Elision(
                self.alloc(Elision::new(Span::new(at, at + 1), &self.b)),
              ));
              cursor = at + 1;
            },
            _ => {
              let Some(init) = inits.next() else {
                return unsupported("enum in this form", start);
              };
              let init_end = init.span().end;
              if init.span().start != at {
                return unsupported("enum in this form", start);
              }
              elements.push(ArrayExpressionElement::from(init));
              cursor = match self.next_sig(init_end, end) {
                Some(comma) if self.byte(comma) == b',' => comma + 1,
                _ => init_end,
              };
            },
          }
        };
        if inits.next().is_some() {
          return unsupported("enum in this form", start);
        }
        Expression::ArrayExpression(self.alloc(ArrayExpression::new(
          Span::new(open, close + 1),
          elements,
          &self.b,
        )))
      },
      _ => return unsupported("enum in this form", start),
    };
    let init_end = init.span().end;
    let decl_end = match self.next_sig(init_end, end) {
      Some(semi) if self.byte(semi) == b';' => semi + 1,
      _ => {
        self.enum_boundary(init_end)?;
        init_end
      },
    };
    let mut declarations = self.vec_with(1);
    declarations.push(VariableDeclarator::new(
      Span::new(id.span.start, init_end),
      BindingPattern::BindingIdentifier(self.alloc(id)),
      None,
      Some(init),
      false,
      &self.b,
    ));
    Ok(VariableDeclaration::new(
      Span::new(start, decl_end),
      VariableDeclarationKind::Let,
      declarations,
      false,
      &self.b,
    ))
  }

  /// Refuses an enum whose rewritten declaration, ending at `end` with no
  /// `;`, does not end there for oxc: what follows on the same line, or a
  /// token that continues the initializer on the next.
  fn enum_boundary(&self, end: u32) -> R<()> {
    let len = self.bytes.len() as u32;
    let Some(next) = self.next_sig(end, len) else {
      return Ok(());
    };
    let byte = self.byte(next);
    if matches!(byte, b';' | b'}') {
      return Ok(());
    }
    let line_break =
      self.text[end as usize..next as usize].contains(['\n', '\r', '\u{2028}', '\u{2029}']);
    let word = || {
      let rest = &self.text[next as usize..];
      let len = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$'))
        .unwrap_or(rest.len());
      &rest[..len]
    };
    let starts_statement = byte.is_ascii_alphabetic() && !matches!(word(), "in" | "instanceof")
      || matches!(byte, b'_' | b'$' | b'\'' | b'"' | b'{' | b'@' | b'#')
      || byte.is_ascii_digit();
    if line_break && starts_statement {
      return Ok(());
    }
    unsupported("enum followed by this", next)
  }

  pub(crate) fn variable_declaration(
    &self,
    loc: &Loc,
    decl: &ast::statement::VariableDeclaration<Loc, Loc>,
  ) -> R<VariableDeclaration<'a>> {
    let kind = match decl.kind {
      ast::VariableKind::Var => VariableDeclarationKind::Var,
      ast::VariableKind::Let => VariableDeclarationKind::Let,
      ast::VariableKind::Const => VariableDeclarationKind::Const,
    };
    let mut declarations = self.vec_with(decl.declarations.len());
    for d in decl.declarations.iter() {
      if d.definite {
        return unsupported("definite declarators", self.start(&d.loc));
      }
      let id = self.binding(&d.id)?;
      let init = match &d.init {
        Some(init) => Some(self.expr(init, None)?),
        None => None,
      };
      declarations.push(VariableDeclarator::new(
        self.span(&d.loc),
        id,
        None,
        init,
        false,
        &self.b,
      ));
    }
    Ok(VariableDeclaration::new(
      self.span(loc),
      kind,
      declarations,
      false,
      &self.b,
    ))
  }
}
