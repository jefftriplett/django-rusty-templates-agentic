use std::borrow::Cow;

use super::filters::ResolveFilter;
use dtl_lexer::types::TemplateString;
use pyo3::exceptions::{PyKeyError, PyValueError};
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyDict, PyList, PyModule, PyString};

use super::output::Output;
use super::types::{Content, Context};
use super::{Render, RenderResult, Resolve, ResolveFailures};
use crate::parse::{StockNode, TagElement};

static SERVICES: PyOnceLock<Py<PyModule>> = PyOnceLock::new();

fn services(py: Python<'_>) -> PyResult<&Bound<'_, PyModule>> {
    Ok(SERVICES
        .get_or_try_init(py, || {
            py.import("django_rusty_templates.stock").map(Bound::unbind)
        })?
        .bind(py))
}

fn value<'py>(
    expression: &TagElement,
    py: Python<'py>,
    template: TemplateString<'_>,
    context: &mut Context,
) -> Result<Bound<'py, PyAny>, crate::error::PyRenderError> {
    match expression.resolve(py, template, context, ResolveFailures::Raise)? {
        Some(content) => Ok(content.to_py(py)),
        None => Ok(context.invalid_value(py, None)?),
    }
}

impl Render for StockNode {
    #[expect(clippy::too_many_lines, reason = "one match arm per stock node")]
    fn render_into(
        &self,
        py: Python<'_>,
        template: TemplateString<'_>,
        context: &mut Context,
        output: &mut Output,
    ) -> super::RenderIntoResult {
        let service = services(py)?;
        match self {
            Self::Node(name, node) => {
                let py_context = super::tags::build_pycontext(py, context)?;
                crate::fallbacks::record("tag", name);
                let rendered = node
                    .0
                    .bind(py)
                    .call_method1("render", (py_context.clone(),));
                super::tags::retrieve_context(py, py_context, context);
                output.push_python(&rendered?, false)?;
            }
            Self::Static { path, target } => {
                let path = value(path, py, template, context)?;
                crate::fallbacks::record("service", "static_url");
                let url = service
                    .getattr("static_url")?
                    .call1((path, context.autoescape))?;
                if let Some(target) = target {
                    context.insert(target.clone(), url)?;
                } else {
                    output.push_python(&url, false)?;
                }
            }
            Self::Prefix { setting, target } => {
                let url = service.getattr("prefix")?.call1((setting,))?;
                if let Some(target) = target {
                    context.insert(target.clone(), url)?;
                } else {
                    output.push_python(&url, false)?;
                }
            }
            Self::Assign {
                kind,
                value: expression,
                target,
            } => {
                let input = expression
                    .as_ref()
                    .map(|expression| value(expression, py, template, context))
                    .transpose()?;
                // The active language is read natively, as the language
                // caches read it; the rest is Django's to compute.
                let assigned = if *kind == "language" {
                    crate::language_cache::get_language(py)?
                } else {
                    service.getattr("assigned_value")?.call1((kind, input))?
                };
                context.insert(target.clone(), assigned)?;
            }
            Self::Flag {
                kind,
                enabled,
                nodes,
            } => {
                let localize = *kind == "localize";
                let previous = if localize {
                    context.use_l10n.replace(*enabled)
                } else {
                    context.use_tz.replace(*enabled)
                };
                let live = context
                    .formatting_context
                    .as_ref()
                    .map(|context| context.bind(py).clone());
                let attribute = if localize { "use_l10n" } else { "use_tz" };
                if let Some(live) = &live {
                    live.setattr(attribute, enabled)?;
                }
                let result = nodes.render_into(py, template, context, output);
                if localize {
                    context.use_l10n = previous;
                } else {
                    context.use_tz = previous;
                }
                if let Some(live) = live {
                    live.setattr(attribute, previous)?;
                }
                result?;
            }
            Self::Override {
                kind,
                value: expression,
                nodes,
            } => {
                let input = value(expression, py, template, context)?;
                let scope = service.getattr("override")?.call1((kind, input))?;
                scope.call_method0("__enter__")?;
                // The cached language or timezone is stale inside the override.
                let date_cache = std::mem::take(&mut context.date_cache);
                let previous_format = std::mem::take(&mut context.number_format);
                let result = nodes.render_into(py, template, context, output);
                context.number_format = previous_format;
                context.date_cache = date_cache;
                scope.call_method1("__exit__", (py.None(), py.None(), py.None()))?;
                result?;
            }
            Self::Translate {
                root,
                filters,
                message_context,
                target,
                cache,
                ..
            } => {
                // A literal message without filters is always marked safe, so
                // its output depends only on the active catalog.
                let fixed = filters.is_empty()
                    && match root {
                        TagElement::TranslatedText(_) => true,
                        TagElement::Text(_) => message_context
                            .as_ref()
                            .is_none_or(|context| matches!(context, TagElement::Text(_))),
                        _ => false,
                    };
                let translation = if fixed {
                    cache.get_or_try_init(py, || self.render_translation(py, template, context))?
                } else {
                    self.render_translation(py, template, context)?
                };
                if let Some(target) = target {
                    context.insert(target.clone(), translation)?;
                } else {
                    output.push_python(&translation, false)?;
                }
            }
            Self::BlockTranslate { .. } => {
                self.render_block_translation(py, template, context, false, output)?;
            }
            Self::Cache {
                timeout,
                name,
                vary,
                cache,
                nodes,
            } => {
                let timeout = value(timeout, py, template, context)?;
                let vary = PyList::new(
                    py,
                    vary.iter()
                        .map(|expression| value(expression, py, template, context))
                        .collect::<Result<Vec<_>, _>>()?,
                )?;
                let explicit_cache = cache.is_some();
                let cache = cache
                    .as_ref()
                    .map(|expression| value(expression, py, template, context))
                    .transpose()?;
                crate::fallbacks::record("service", "cache_entry");
                let entry = service.getattr("cache_entry")?.call1((
                    timeout,
                    name,
                    vary,
                    cache,
                    explicit_cache,
                ))?;
                let cached = entry.get_item(0)?;
                if cached.is_none() {
                    let mut body = Output::default();
                    nodes.render_into(py, template, context, &mut body)?;
                    let body = body.into_python(py)?;
                    entry
                        .get_item(1)?
                        .call_method1("set", (entry.get_item(2)?, &body, entry.get_item(3)?))?;
                    output.push_python(&body, false)?;
                } else {
                    output.push_python(&cached, false)?;
                }
            }
        }
        Ok(())
    }

    fn render<'t>(
        &self,
        py: Python<'_>,
        template: TemplateString<'t>,
        context: &mut Context,
    ) -> RenderResult<'t> {
        let mut output = Output::default();
        self.render_into(py, template, context, &mut output)?;
        Ok(Cow::Owned(output.into_string(py)?))
    }
}

impl StockNode {
    fn render_translation<'py>(
        &self,
        py: Python<'py>,
        template: TemplateString<'_>,
        context: &mut Context,
    ) -> Result<Bound<'py, PyAny>, crate::error::PyRenderError> {
        let Self::Translate {
            root,
            filters,
            noop,
            message_context,
            ..
        } = self
        else {
            unreachable!("translation renderer");
        };
        let service = services(py)?;
        let message_context = message_context
            .as_ref()
            .map(|expression| value(expression, py, template, context))
            .transpose()?;
        // Django compiles _("literal") into a translation promise.
        // TranslateNode's noop/context options do not retranslate it.
        let literal = match root {
            TagElement::TranslatedText(text) => Some(TagElement::Text(*text)),
            _ => None,
        };
        let resolved = literal.as_ref().unwrap_or(root).resolve(
            py,
            template,
            context,
            ResolveFailures::IgnoreVariableDoesNotExist,
        )?;
        let missing = resolved.is_none();
        let safe = if matches!(root, TagElement::Text(_) | TagElement::TranslatedText(_)) {
            Some(true)
        } else {
            None
        };
        let input = match resolved {
            Some(Content::String(text)) if safe.is_some() => {
                PyString::new(py, text.as_raw()).into_any()
            }
            Some(content) => content.to_py(py),
            None => {
                let name = match root {
                    TagElement::Variable(variable) => Some(template.content(variable.at)),
                    _ => None,
                };
                context.invalid_value(py, name)?
            }
        };
        let noop = missing || (literal.is_none() && *noop);
        let message_context = if literal.is_some() {
            None
        } else {
            message_context
        };
        crate::fallbacks::record("service", "translate");
        Ok(if filters.is_empty() {
            service.getattr("render_translation")?.call1((
                input,
                noop,
                message_context,
                context.autoescape,
                context.use_l10n,
                context.use_tz,
                context
                    .formatting_context
                    .as_ref()
                    .map(|live| live.bind(py)),
                safe,
            ))?
        } else {
            let initial =
                service
                    .getattr("translate")?
                    .call1((input, noop, message_context, false, safe))?;
            let mut result = Some(Content::Py(initial));
            if !missing || context.string_if_invalid.is_empty() {
                for filter in filters {
                    result = filter.resolve(result, py, template, context)?;
                }
            }
            let result =
                result.map_or_else(|| py.None().into_bound(py), |content| content.to_py(py));
            service
                .getattr("finish_translation")?
                .call1((result, context.value_formatting_context(py)?))?
        })
    }

    #[expect(
        clippy::too_many_lines,
        reason = "follows Django's BlockTranslateNode.render step by step"
    )]
    fn render_block_translation(
        &self,
        py: Python<'_>,
        template: TemplateString<'_>,
        context: &mut Context,
        nested: bool,
        output: &mut Output,
    ) -> super::RenderIntoResult {
        let Self::BlockTranslate {
            singular,
            plural,
            variables,
            bindings,
            counter,
            message_context,
            trimmed,
            target,
            tag_name,
            cache,
        } = self
        else {
            unreachable!("block translation renderer");
        };
        let service = services(py)?;
        let literal_context = message_context
            .as_ref()
            .is_none_or(|context| matches!(context, TagElement::Text(_)));
        let message_context = message_context
            .as_ref()
            .map(|expression| value(expression, py, template, context))
            .transpose()?;
        let resolved = bindings
            .iter()
            .map(|(name, expression)| {
                value(expression, py, template, context).map(|value| (name, value))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let scope = context
            .formatting_context
            .as_ref()
            .map(|live| live.bind(py).call_method0("push"))
            .transpose()?;
        let mut names = Vec::new();
        for (name, value) in resolved {
            if let Some(live) = &context.formatting_context {
                live.bind(py).set_item(name, &value)?;
            }
            context.append(name.clone(), value);
            names.push(name.clone());
        }
        let result = (|| {
            let count = if let Some((name, expression)) = counter
                .as_ref()
                .filter(|_| plural.as_ref().is_some_and(|message| !message.is_empty()))
            {
                let count = value(expression, py, template, context)?;
                if let Some(live) = &context.formatting_context {
                    live.bind(py).set_item(name, &count)?;
                }
                context.append(name.clone(), count.clone());
                names.push(name.clone());
                Some(count)
            } else {
                None
            };
            let translate = || {
                crate::fallbacks::record("service", "block_translation_message");
                service.getattr("block_translation_message")?.call1((
                    singular,
                    plural,
                    count.as_ref(),
                    counter.as_ref().map(|(name, _)| name),
                    message_context.as_ref(),
                    trimmed,
                    tag_name,
                ))
            };
            // Without a count, the message depends only on the active catalog.
            // The nested retry runs with translations deactivated; it would
            // only crowd real catalogs out of the cache.
            let message = if count.is_none() && literal_context && !nested {
                cache.get_or_try_init(py, translate)?
            } else {
                translate()?
            };
            let data = PyDict::new(py);
            for name in variables {
                let input = match context.resolve_root(py, name)? {
                    Some(input) => input,
                    None => context.invalid_value(py, Some(name))?,
                };
                // Django renders each value as `{{ name }}` would.
                let mut text = Output::default();
                Content::Py(input).render_into(context, &mut text)?;
                data.set_item(name, text.into_python(py)?)?;
            }
            let result = match message.rem(&data) {
                Ok(result) => result,
                Err(error)
                    if error.is_instance_of::<PyKeyError>(py)
                        || error.is_instance_of::<PyValueError>(py) =>
                {
                    // Django's helper reports a malformed translation, or
                    // returns None to retry with translations deactivated.
                    service
                        .getattr("finish_block_translation")?
                        .call1((message, data, tag_name, nested))?
                }
                Err(error) => return Err(error.into()),
            };
            Ok::<_, crate::error::PyRenderError>(result)
        })();
        for name in names.iter().rev() {
            context.pop_variable(name);
        }
        if let Some(scope) = scope {
            scope.call_method1("__exit__", (py.None(), py.None(), py.None()))?;
        }
        let translation = result?;
        if translation.is_none() {
            let override_scope = service
                .getattr("override")?
                .call1(("language", py.None()))?;
            override_scope.call_method0("__enter__")?;
            let date_cache = std::mem::take(&mut context.date_cache);
            let previous_format = std::mem::take(&mut context.number_format);
            let result = self.render_block_translation(py, template, context, true, output);
            context.number_format = previous_format;
            context.date_cache = date_cache;
            override_scope.call_method1("__exit__", (py.None(), py.None(), py.None()))?;
            return result;
        }
        if let Some(target) = target {
            let safe = py
                .import("django.utils.safestring")?
                .getattr("mark_safe")?
                .call1((translation,))?;
            context.insert(target.clone(), safe)?;
        } else {
            output.push_python(&translation, false)?;
        }
        Ok(())
    }
}
