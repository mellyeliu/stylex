//! Imports and exports.

use flow_parser::ast;
use flow_parser::ast::statement::StatementInner as S;
use flow_parser::loc::Loc;
use oxc_ast::ast::*;
use oxc_span::Span;

use crate::{Cx, R, unsupported};

impl<'a> Cx<'a, '_> {
  /// A module export name: an identifier, or a string (`"a-b" as c`).
  fn export_name(
    &self,
    id: &ast::Identifier<Loc, Loc>,
    reference: bool,
  ) -> R<ModuleExportName<'a>> {
    let span = self.span(&id.loc);
    if matches!(self.byte(span.start), b'"' | b'\'') {
      return Ok(ModuleExportName::StringLiteral(
        self.string_at(span, &id.name)?,
      ));
    }
    Ok(if reference {
      ModuleExportName::IdentifierReference(self.ident_ref(id))
    } else {
      ModuleExportName::IdentifierName(self.ident_name(id))
    })
  }

  fn with_clause(
    &self,
    attributes: &Option<(
      Loc,
      Vec<ast::statement::import_declaration::ImportAttribute<Loc, Loc>>,
    )>,
    at: u32,
  ) -> R<()> {
    if attributes.is_some() {
      return unsupported("import attributes", at);
    }
    Ok(())
  }

  pub(crate) fn import_declaration(
    &self,
    loc: &Loc,
    decl: &ast::statement::ImportDeclaration<Loc, Loc>,
  ) -> R<Statement<'a>> {
    use ast::statement::import_declaration::Specifier;
    let span = self.span(loc);
    self.with_clause(&decl.attributes, span.start)?;
    let mut specifiers = None;
    if decl.default.is_some() || decl.specifiers.is_some() {
      let mut list = self.vec();
      if let Some(default) = &decl.default {
        let local = self.binding_ident(&default.identifier);
        list.push(ImportDeclarationSpecifier::ImportDefaultSpecifier(
          self.alloc(ImportDefaultSpecifier::new(local.span, local, &self.b)),
        ));
      }
      match &decl.specifiers {
        Some(Specifier::ImportNamespaceSpecifier((nloc, id))) => {
          let local = self.binding_ident(id);
          let own = self.span(nloc);
          list.push(ImportDeclarationSpecifier::ImportNamespaceSpecifier(
            self.alloc(ImportNamespaceSpecifier::new(
              Span::new(own.start, local.span.end),
              local,
              &self.b,
            )),
          ));
        },
        Some(Specifier::ImportNamedSpecifiers(named)) => {
          for specifier in named {
            let imported = self.export_name(&specifier.remote, false)?;
            let local = match &specifier.local {
              Some(local) => self.binding_ident(local),
              None => self.binding_ident(&specifier.remote),
            };
            let start = match &imported {
              ModuleExportName::IdentifierName(id) => id.span.start,
              ModuleExportName::IdentifierReference(id) => id.span.start,
              ModuleExportName::StringLiteral(s) => s.span.start,
            };
            list.push(ImportDeclarationSpecifier::ImportSpecifier(self.alloc(
              ImportSpecifier::new(
                Span::new(start, local.span.end),
                imported,
                local,
                ImportOrExportKind::Value,
                &self.b,
              ),
            )));
          }
        },
        None => {},
      }
      specifiers = Some(list);
    }
    let source = self.string_literal(&decl.source.0, &decl.source.1)?;
    let phase = match decl.phase {
      Some(ast::statement::ImportPhase::Defer) => Some(ImportPhase::Defer),
      None => None,
    };
    Ok(Statement::ImportDeclaration(self.alloc(
      ImportDeclaration::new(
        span,
        specifiers,
        source,
        phase,
        None,
        ImportOrExportKind::Value,
        &self.b,
      ),
    )))
  }

  fn declaration(&self, stmt: &ast::statement::Statement<Loc, Loc>) -> R<Declaration<'a>> {
    match &**stmt {
      S::FunctionDeclaration { .. }
      | S::ClassDeclaration { .. }
      | S::VariableDeclaration { .. } => match self.statement(stmt)? {
        Statement::FunctionDeclaration(f) => Ok(Declaration::FunctionDeclaration(f)),
        Statement::ClassDeclaration(c) => Ok(Declaration::ClassDeclaration(c)),
        Statement::VariableDeclaration(v) => Ok(Declaration::VariableDeclaration(v)),
        _ => unsupported("exported declaration", self.start(stmt.loc())),
      },
      S::ComponentDeclaration { loc, inner } => Ok(Declaration::FunctionDeclaration(
        self.alloc(self.component(loc, inner)?),
      )),
      S::EnumDeclaration { loc, inner } => Ok(Declaration::VariableDeclaration(
        self.alloc(self.enum_declaration(loc, inner)?),
      )),
      _ => unsupported("exported declaration kind", self.start(stmt.loc())),
    }
  }

  pub(crate) fn export_named(
    &self,
    loc: &Loc,
    decl: &ast::statement::ExportNamedDeclaration<Loc, Loc>,
  ) -> R<Statement<'a>> {
    use ast::statement::export_named_declaration::Specifier;
    let span = self.span(loc);
    self.with_clause(&decl.attributes, span.start)?;
    if let Some(declaration) = &decl.declaration {
      let declaration = self.declaration(declaration)?;
      return Ok(Statement::ExportDeclaration(
        self.alloc(ExportDeclaration::new(span, declaration, &self.b)),
      ));
    }
    let source = match &decl.source {
      Some((sloc, lit)) => Some(self.string_literal(sloc, lit)?),
      None => None,
    };
    match &decl.specifiers {
      Some(Specifier::ExportBatchSpecifier(batch)) => {
        let Some(source) = source else {
          return unsupported("export * without a source", span.start);
        };
        let exported = match &batch.specifier {
          Some(id) => Some(self.export_name(id, false)?),
          None => None,
        };
        Ok(Statement::ExportAllDeclaration(self.alloc(
          ExportAllDeclaration::new(
            span,
            exported,
            source,
            None,
            ImportOrExportKind::Value,
            &self.b,
          ),
        )))
      },
      Some(Specifier::ExportSpecifiers(list)) => {
        let mut specifiers = self.vec_with(list.len());
        for specifier in list {
          if specifier.export_kind == ast::statement::ExportKind::ExportType {
            return unsupported("type export specifiers", span.start);
          }
          let local = self.export_name(&specifier.local, source.is_none())?;
          let exported = match &specifier.exported {
            Some(exported) => self.export_name(exported, false)?,
            None => self.export_name(&specifier.local, false)?,
          };
          let start = match &local {
            ModuleExportName::IdentifierName(id) => id.span.start,
            ModuleExportName::IdentifierReference(id) => id.span.start,
            ModuleExportName::StringLiteral(s) => s.span.start,
          };
          let end = match &exported {
            ModuleExportName::IdentifierName(id) => id.span.end,
            ModuleExportName::IdentifierReference(id) => id.span.end,
            ModuleExportName::StringLiteral(s) => s.span.end,
          };
          specifiers.push(ExportSpecifier::new(
            Span::new(start, end),
            local,
            exported,
            ImportOrExportKind::Value,
            &self.b,
          ));
        }
        Ok(match source {
          Some(source) => Statement::ExportFromDeclaration(self.alloc(ExportFromDeclaration::new(
            span,
            specifiers,
            source,
            ImportOrExportKind::Value,
            None,
            &self.b,
          ))),
          None => Statement::ExportNamedDeclaration(self.alloc(ExportNamedDeclaration::new(
            span,
            specifiers,
            ImportOrExportKind::Value,
            &self.b,
          ))),
        })
      },
      None => unsupported("export without specifiers", span.start),
    }
  }

  pub(crate) fn export_default(
    &self,
    loc: &Loc,
    decl: &ast::statement::ExportDefaultDeclaration<Loc, Loc>,
  ) -> R<Statement<'a>> {
    use ast::statement::export_default_declaration::Declaration as D;
    let span = self.span(loc);
    let declaration = match &decl.declaration {
      D::Expression(e) => ExportDefaultDeclarationKind::from(self.expr(e, None)?),
      D::Declaration(stmt) => match &**stmt {
        S::FunctionDeclaration { loc, inner } => {
          let function = self.function(loc, inner, FunctionType::FunctionDeclaration)?;
          ExportDefaultDeclarationKind::FunctionDeclaration(self.alloc(function))
        },
        S::ClassDeclaration { loc, inner } => {
          let class = self.class(loc, inner, ClassType::ClassDeclaration)?;
          ExportDefaultDeclarationKind::ClassDeclaration(self.alloc(class))
        },
        S::ComponentDeclaration { loc, inner } => {
          let function = self.component(loc, inner)?;
          ExportDefaultDeclarationKind::FunctionDeclaration(self.alloc(function))
        },
        _ => return unsupported("default-exported declaration kind", span.start),
      },
    };
    Ok(Statement::ExportDefaultDeclaration(self.alloc(
      ExportDefaultDeclaration::new(span, declaration, &self.b),
    )))
  }
}
