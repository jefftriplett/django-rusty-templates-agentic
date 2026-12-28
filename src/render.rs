mod callbacks;
pub mod common;
pub mod dateformat;
pub mod filters;
pub mod humanize;
pub mod inheritance;
mod l10n;
pub(crate) mod live;
pub mod lorem;
pub mod output;
mod stack;
mod stock;
pub mod tags;
mod timesince;
pub mod types;
pub mod urlize;

use std::borrow::Cow;

use pyo3::prelude::*;

use dtl_lexer::types::TemplateString;

use crate::error::{PyRenderError, join_type_error};
use crate::parse::{Tag, TokenTree};
use output::Output;
use types::{Content, Context};

pub type ResolveResult<'t, 'py> = Result<Option<Content<'t, 'py>>, PyRenderError>;
pub type RenderResult<'t> = Result<Cow<'t, str>, PyRenderError>;
pub type RenderIntoResult = Result<(), PyRenderError>;

/// Retain non-string results until joining, just as Django's `NodeList` does.
/// Valid string rendering does not allocate a result list.
#[derive(Default)]
pub(crate) struct JoinResults(Vec<(usize, Py<PyAny>)>);

impl JoinResults {
    pub(crate) fn push(&mut self, index: usize, value: Py<PyAny>) {
        self.0.push((index, value));
    }
    pub(crate) fn collect(&mut self, index: usize, result: RenderIntoResult) -> RenderIntoResult {
        match result {
            Err(PyRenderError::InvalidTagResult(value)) => {
                self.push(index, value);
                Ok(())
            }
            result => result,
        }
    }
    pub(crate) fn finish(self, py: Python<'_>) -> RenderIntoResult {
        if let Some((index, value)) = self.0.first() {
            return Err(join_type_error(*index, value.bind(py))?.into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolveFailures {
    Raise,
    IgnoreVariableDoesNotExist,
}

/// Trait for resolving a template element into content suitable for
/// further processing by another template element.
trait Resolve {
    fn resolve<'t, 'py>(
        &self,
        py: Python<'py>,
        template: TemplateString<'t>,
        context: &mut Context,
        failures: ResolveFailures,
    ) -> ResolveResult<'t, 'py>;
}

/// Trait for rendering a template element into content suitable for
/// output in the completely processed template.
pub trait Render {
    fn render<'t>(
        &self,
        py: Python<'_>,
        template: TemplateString<'t>,
        context: &mut Context,
    ) -> RenderResult<'t>;

    /// Append output while keeping Python-owned text alive only for the copy.
    /// Capture boundaries can retain the default owned-result implementation.
    fn render_into(
        &self,
        py: Python<'_>,
        template: TemplateString<'_>,
        context: &mut Context,
        output: &mut Output,
    ) -> RenderIntoResult {
        output.push_str(&self.render(py, template, context)?);
        Ok(())
    }
}

/// Trait for evaluating an expression in a boolean context
pub trait Evaluate {
    fn evaluate(
        &self,
        py: Python<'_>,
        template: TemplateString<'_>,
        context: &mut Context,
    ) -> Result<bool, PyRenderError>;
}

/// All resolvable template elements can be rendered
impl<T> Render for T
where
    T: Resolve,
{
    fn render<'t>(
        &self,
        py: Python<'_>,
        template: TemplateString<'t>,
        context: &mut Context,
    ) -> RenderResult<'t> {
        match self.resolve(py, template, context, ResolveFailures::Raise)? {
            Some(content) => Ok(content.render(context)?),
            None => Ok(Cow::Borrowed("")),
        }
    }

    fn render_into(
        &self,
        py: Python<'_>,
        template: TemplateString<'_>,
        context: &mut Context,
        output: &mut Output,
    ) -> RenderIntoResult {
        if let Some(content) = self.resolve(py, template, context, ResolveFailures::Raise)? {
            content.render_into(context, output)?;
        }
        Ok(())
    }
}

impl Render for Vec<TokenTree> {
    fn render<'t>(
        &self,
        py: Python<'_>,
        template: TemplateString<'t>,
        context: &mut Context,
    ) -> RenderResult<'t> {
        match self.len() {
            0 => Ok(Cow::Borrowed("")),
            1 => match self[0].render(py, template, context) {
                Err(PyRenderError::InvalidTagResult(value)) => {
                    let mut join = JoinResults::default();
                    join.push(0, value);
                    join.finish(py)?;
                    Ok(Cow::Borrowed(""))
                }
                result => result,
            },
            _ => {
                let mut rendered = Output::default();
                self.render_into(py, template, context, &mut rendered)?;
                Ok(Cow::Owned(rendered.into_string(py)?))
            }
        }
    }
    fn render_into(
        &self,
        py: Python<'_>,
        template: TemplateString<'_>,
        context: &mut Context,
        output: &mut Output,
    ) -> RenderIntoResult {
        let mut join = JoinResults::default();
        join.render_nodes(py, template, context, output, self, 0)?;
        join.finish(py)
    }
}

impl JoinResults {
    pub(crate) fn render_nodes(
        &mut self,
        py: Python<'_>,
        template: TemplateString<'_>,
        context: &mut Context,
        output: &mut Output,
        nodes: &[TokenTree],
        offset: usize,
    ) -> RenderIntoResult {
        let mut index = 0;
        while let Some(node) = nodes.get(index) {
            if !context.can_start_native_run() || node.as_tag().is_some_and(Tag::observes_context) {
                self.collect(
                    offset + index,
                    node.render_into(py, template, context, output),
                )?;
                index += 1;
                continue;
            }
            // Test reachability once per run, including when Python has
            // retained the context. A child can promote its parent scopes.
            let mut run = |context: &mut Context| -> RenderIntoResult {
                let native = context.formatting_context.is_none();
                while let Some(next) = nodes.get(index) {
                    if next.as_tag().is_some_and(Tag::observes_context) {
                        break;
                    }
                    self.collect(
                        offset + index,
                        next.render_into(py, template, context, output),
                    )?;
                    index += 1;
                    if native && context.formatting_context.is_some() {
                        break;
                    }
                }
                Ok(())
            };
            context
                .shadowed(py, &mut run)?
                .unwrap_or_else(|| run(context))?;
        }
        Ok(())
    }
}

impl<T> Render for Option<T>
where
    T: Render,
{
    fn render<'t>(
        &self,
        py: Python<'_>,
        template: TemplateString<'t>,
        context: &mut Context,
    ) -> RenderResult<'t> {
        Ok(match self {
            Some(inner) => inner.render(py, template, context)?,
            None => Cow::Borrowed(""),
        })
    }

    fn render_into(
        &self,
        py: Python<'_>,
        template: TemplateString<'_>,
        context: &mut Context,
        output: &mut Output,
    ) -> RenderIntoResult {
        match self {
            Some(inner) => inner.render_into(py, template, context, output),
            None => Ok(()),
        }
    }
}
