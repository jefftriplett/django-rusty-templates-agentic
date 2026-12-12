use pyo3::prelude::*;

#[pymodule]
pub mod django_rusty_templates {
    use std::borrow::Cow;
    use std::collections::HashMap;
    use std::hash::{Hash, Hasher};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};

    use crate::gc::{Gc, GcOnceLock, Trace};
    use pyo3::exceptions::{
        PyAttributeError, PyException, PyImportError, PyNotImplementedError, PyOverflowError,
        PyTypeError, PyValueError,
    };
    use pyo3::import_exception;
    use pyo3::intern;
    use pyo3::prelude::*;
    use pyo3::sync::{MutexExt, PyOnceLock};
    use pyo3::types::{PyBool, PyDict, PyIterator, PyList, PyString, PyTuple};
    use pyo3::{PyTraverseError, PyVisit};

    use crate::error::{PyRenderError, RenderError};
    use crate::loaders::{
        AppDirsLoader, CachedLoader, ExternalLoader, FileSystemLoader, Loader, LocMemLoader, Lookup,
    };
    use crate::parse::{Fallback, Parser, PartialDefinition, Tag, TokenTree};
    use crate::render::types::{Context, PyContext};
    use crate::render::{Render, RenderResult};
    use crate::utils::PyResultMethods;
    use dtl_lexer::types::TemplateString;

    import_exception!(django.core.exceptions, ImproperlyConfigured);
    import_exception!(django.template.base, VariableDoesNotExist);
    import_exception!(django.template.exceptions, TemplateDoesNotExist);
    import_exception!(django.template.exceptions, TemplateSyntaxError);
    import_exception!(django.template.library, InvalidTemplateLibrary);
    import_exception!(django.urls, NoReverseMatch);

    #[pyfunction]
    fn _start_fallbacks() {
        crate::fallbacks::start();
    }

    #[pyfunction]
    fn _finish_fallbacks() -> PyResult<crate::fallbacks::Report> {
        crate::fallbacks::finish().ok_or_else(|| {
            pyo3::exceptions::PyRuntimeError::new_err("No fallback capture on this thread")
        })
    }

    static DJANGO_CONTEXT: PyOnceLock<Py<PyAny>> = PyOnceLock::new();

    static TEMPLATE_RENDERED: PyOnceLock<Py<PyAny>> = PyOnceLock::new();

    static IMPORT_STRING: PyOnceLock<Py<PyAny>> = PyOnceLock::new();

    static SAFE_STRING: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
    static WEAKREF: PyOnceLock<Py<PyAny>> = PyOnceLock::new();

    /// Experimental JSON-only runtime sharing its parser/renderer with browser Wasm.
    #[pyclass]
    pub struct PortableEngine {
        inner: dtl_core::Engine,
    }

    #[pymethods]
    impl PortableEngine {
        /// A copy shares the original, like `Engine`.
        fn __copy__(slf: Py<Self>) -> Py<Self> {
            slf
        }

        fn __deepcopy__(slf: Py<Self>, _memo: &Bound<'_, PyAny>) -> Py<Self> {
            slf
        }

        #[new]
        fn new() -> Self {
            Self {
                inner: dtl_core::Engine::new(),
            }
        }

        fn add_template(&mut self, name: &str, source: &str) -> PyResult<()> {
            self.inner
                .add_template(name, source)
                .map_err(PyValueError::new_err)
        }

        fn render_json(&self, name: &str, context_json: &str) -> PyResult<String> {
            self.inner
                .render(name, context_json)
                .map_err(PyValueError::new_err)
        }
    }

    trait WithSourceCode {
        fn with_source_code(
            err: miette::Report,
            source: impl miette::SourceCode + 'static,
        ) -> PyErr;
    }

    impl WithSourceCode for TemplateSyntaxError {
        fn with_source_code(
            err: miette::Report,
            source: impl miette::SourceCode + 'static,
        ) -> PyErr {
            let miette_err = err.with_source_code(source);
            Self::new_err(format!("{miette_err:?}"))
        }
    }

    impl WithSourceCode for VariableDoesNotExist {
        fn with_source_code(
            err: miette::Report,
            source: impl miette::SourceCode + 'static,
        ) -> PyErr {
            let miette_err = err.with_source_code(source);
            let report = format!("{miette_err:?}");
            // Work around old-style Python formatting in VariableDoesNotExist.__str__
            let report = report.replace('%', "%%");
            Self::new_err(report)
        }
    }

    impl WithSourceCode for PyOverflowError {
        fn with_source_code(
            err: miette::Report,
            source: impl miette::SourceCode + 'static,
        ) -> PyErr {
            let miette_err = err.with_source_code(source);
            Self::new_err(format!("{miette_err:?}"))
        }
    }

    impl WithSourceCode for PyValueError {
        fn with_source_code(
            err: miette::Report,
            source: impl miette::SourceCode + 'static,
        ) -> PyErr {
            let miette_err = err.with_source_code(source);
            Self::new_err(format!("{miette_err:?}"))
        }
    }

    #[derive(Clone)]
    #[pyclass(frozen, skip_from_py_object)]
    struct LoaderView {
        engine: Gc<Engine>,
        path: Vec<usize>,
    }

    impl PartialEq for LoaderView {
        fn eq(&self, other: &Self) -> bool {
            Gc::ptr_eq(&self.engine, &other.engine) && self.path == other.path
        }
    }

    fn loader_at<'a>(loaders: &'a mut [Loader], path: &[usize]) -> &'a mut Loader {
        let (index, rest) = path.split_first().expect("loader path is nonempty");
        let loader = &mut loaders[*index];
        if rest.is_empty() {
            return loader;
        }
        let Loader::Cached(loader) = loader else {
            unreachable!("only cached loaders have children")
        };
        loader_at(&mut loader.loaders, rest)
    }

    impl LoaderView {
        fn with_loader<R>(&self, py: Python<'_>, operation: impl FnOnce(&mut Loader) -> R) -> R {
            let mut loaders = self
                .engine
                .template_loaders
                .lock_py_attached(py)
                .expect("Mutex should not be poisoned");
            operation(loader_at(&mut loaders, &self.path))
        }

        fn name(&self, py: Python<'_>) -> std::borrow::Cow<'static, str> {
            self.with_loader(py, |loader| match loader {
                Loader::FileSystem(_) => "django.template.loaders.filesystem.Loader".into(),
                Loader::AppDirs(_) => "django.template.loaders.app_directories.Loader".into(),
                Loader::Cached(_) => "django.template.loaders.cached.Loader".into(),
                Loader::LocMem(_) => "django.template.loaders.locmem.Loader".into(),
                Loader::External(loader) => loader.name.clone().into(),
            })
        }
    }

    #[pymethods]
    impl LoaderView {
        fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
            self.engine.trace(&visit)
        }

        fn __eq__(&self, other: &Bound<'_, PyAny>) -> bool {
            let other = other.getattr("_native").unwrap_or_else(|_| other.clone());
            other
                .extract::<PyRef<'_, Self>>()
                .is_ok_and(|other| self == &*other)
        }

        #[getter]
        fn engine(&self) -> PyEngine {
            PyEngine {
                engine: self.engine.clone(),
            }
        }

        #[getter]
        fn has_external(&self, py: Python<'_>) -> bool {
            self.with_loader(py, |loader| loader.has_external())
        }

        #[getter]
        fn external(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
            let Some(loader) = self.with_loader(py, |loader| match loader {
                Loader::External(loader) => Some(loader.clone_ref(py)),
                _ => None,
            }) else {
                return Ok(None);
            };
            // A Python constructor may recursively load another template.
            // Release the engine's lock before calling it.
            let instance = loader.instance.get_or_try_init(py, || -> PyResult<_> {
                let engine = self.engine().into_pyobject(py)?.into_any();
                let args = std::iter::once(engine)
                    .chain(loader.args.iter().map(|arg| arg.bind(py).clone()));
                let args = PyTuple::new(py, args.collect::<Vec<_>>())?;
                Ok(loader.class.bind(py).call1(args)?.unbind())
            })?;
            Ok(Some(instance.clone_ref(py)))
        }

        fn _origin(&self, name: String, template_name: String, source: Py<PyAny>) -> Origin {
            Origin {
                name,
                template_name: Some(template_name),
                loader: Some(self.clone()),
                custom_source: Some(Gc::new(source)),
            }
        }

        #[getter]
        fn is_cached(&self, py: Python<'_>) -> bool {
            self.with_loader(py, |loader| matches!(loader, Loader::Cached(_)))
        }

        #[getter]
        fn loaders(&self, py: Python<'_>) -> Vec<Self> {
            let count = self.with_loader(py, |loader| match loader {
                Loader::Cached(loader) => loader.loaders.len(),
                _ => 0,
            });
            (0..count)
                .map(|index| {
                    let mut path = self.path.clone();
                    path.push(index);
                    Self {
                        engine: self.engine.clone(),
                        path,
                    }
                })
                .collect()
        }

        fn get_dirs<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
            let uses_engine_dirs = self.with_loader(
                py,
                |loader| matches!(loader, Loader::FileSystem(loader) if loader.uses_engine_dirs),
            );
            if uses_engine_dirs && let Some(configuration) = &self.engine.configuration {
                return Ok(configuration
                    .bind(py)
                    .get_item("dirs")?
                    .expect("configured dirs"));
            }
            let own = self.with_loader(py, |loader| match loader {
                Loader::FileSystem(loader) => Some(loader.dirs.clone()),
                _ => None,
            });
            if let Some(dirs) = own {
                if let Some(configuration) = &self.engine.configuration {
                    let mut configured = configuration
                        .bind(py)
                        .get_item("loaders")?
                        .expect("configured loaders");
                    for (position, index) in self.path.iter().enumerate() {
                        configured = configured.get_item(*index)?;
                        if position + 1 < self.path.len() {
                            configured = configured.get_item(1)?;
                        }
                    }
                    if !configured.is_instance_of::<PyString>() {
                        return configured.get_item(1);
                    }
                }
                return Ok(PyList::new(
                    py,
                    dirs.iter().map(|directory| directory.to_string_lossy()),
                )?
                .into_any());
            }
            if self.name(py) == "django.template.loaders.app_directories.Loader" {
                return Ok(PyList::new(
                    py,
                    crate::loaders::get_app_template_dirs(py, "templates")?,
                )?
                .into_any());
            }
            let dirs = PyList::empty(py);
            for loader in self.loaders(py) {
                for directory in loader.get_dirs(py)?.try_iter()? {
                    dirs.append(directory?)?;
                }
            }
            Ok(dirs.into_any())
        }

        fn reset(&self, py: Python<'_>) {
            let discarded = self.with_loader(py, |loader| match loader {
                Loader::Cached(loader) => loader.clear(py),
                _ => crate::loaders::Discarded::default(),
            });
            drop(discarded);
            for loader in self.loaders(py) {
                loader.reset(py);
            }
        }

        #[getter(get_template_cache)]
        fn get_template_cache<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
            self.with_loader(py, |loader| match loader {
                Loader::Cached(loader) => loader.view(py, &self.path, &self.engine),
                _ => Ok(PyDict::new(py)),
            })
        }

        #[pyo3(signature = (template_name, skip=None))]
        #[expect(
            clippy::unused_self,
            reason = "mirrors Django's cached Loader.cache_key instance method"
        )]
        fn cache_key(
            &self,
            py: Python<'_>,
            template_name: Bound<'_, PyAny>,
            skip: Option<Bound<'_, PyAny>>,
        ) -> PyResult<String> {
            let name: String = template_name.str()?.extract()?;
            let mut matching = Vec::<String>::new();
            if let Some(skip) = skip {
                for origin in skip.try_iter()? {
                    let origin = origin?;
                    if origin.getattr("template_name")?.eq(&template_name)? {
                        matching.push(origin.getattr("name")?.extract()?);
                    }
                }
            }
            if matching.is_empty() {
                return Ok(name);
            }
            let bytes = pyo3::types::PyBytes::new(py, matching.join("|").as_bytes());
            let hash: String = py
                .import("hashlib")?
                .getattr("sha1")?
                .call1((bytes,))?
                .call_method0("hexdigest")?
                .extract()?;
            Ok(format!("{name}-{hash}"))
        }

        fn _cache_missing(
            &self,
            py: Python<'_>,
            key: String,
            tried: Vec<(String, String)>,
        ) -> PyResult<()> {
            let discarded = self.with_loader(py, |loader| match loader {
                Loader::Cached(loader) => loader.store(
                    py,
                    key,
                    Err(crate::loaders::LoaderError { tried }),
                    &self.engine,
                ),
                _ => Ok(crate::loaders::Discarded::default()),
            })?;
            drop(discarded);
            Ok(())
        }

        fn _cache_template(
            &self,
            py: Python<'_>,
            key: String,
            renderer: Bound<'_, PyAny>,
        ) -> PyResult<()> {
            let origin = renderer.getattr("origin")?;
            let origin_loader = origin.getattr("loader")?;
            let native_loader = origin_loader.getattr("_native").unwrap_or(origin_loader);
            let loader = native_loader.extract::<PyRef<'_, Self>>()?;
            let template = if let Ok(native) = renderer.extract::<PyRef<'_, Template>>() {
                let mut template = native.clone();
                template.set_loader_path(loader.path[self.path.len()..].to_vec());
                template
            } else {
                Template {
                    filename: Some(PathBuf::from(origin.getattr("name")?.extract::<String>()?)),
                    template: Arc::from(renderer.getattr("source")?.extract::<String>()?),
                    nodes: Gc::new(Vec::new()),
                    has_inheritance: false,
                    has_python_callbacks: false,
                    interop_fragment: false,
                    api: Api::Engine,
                    owner_handle: OwnerHandle::default(),
                    engine: self.engine.clone(),
                    template_name: Some(renderer.getattr("name")?.extract()?),
                    loader_path: loader.path[self.path.len()..].to_vec(),
                    custom_source: origin
                        .getattr("_native_origin")?
                        .extract::<PyRef<'_, Origin>>()?
                        .custom_source
                        .clone(),
                    caches: TemplateCaches::default(),
                    python_renderer: Some(Gc::new(renderer.unbind())),
                }
            };
            let discarded = self.with_loader(py, |loader| match loader {
                Loader::Cached(loader) => loader.store(py, key, Ok(template), &self.engine),
                _ => Ok(crate::loaders::Discarded::default()),
            })?;
            drop(discarded);
            Ok(())
        }

        fn get_template(&self, py: Python<'_>, template_name: String) -> PyResult<Template> {
            let lookup = self
                .with_loader(py, |loader| {
                    loader.find_template(py, &template_name, &self.engine)
                })
                .map_err(|error| template_does_not_exist(template_name.clone(), error.tried))??;
            let mut template = match lookup {
                Lookup::Cached(template) => template,
                // Compile without the loader lock, as the engine's `get_template` does.
                source @ Lookup::Source { .. } => {
                    let template = source.into_template(
                        py,
                        &template_name,
                        self.engine.clone(),
                        &self.path,
                    )?;
                    self.with_loader(py, |loader| {
                        loader.cache_template(py, &template_name, &template, &self.engine)
                    })?;
                    template
                }
            };
            let mut path = self.path.clone();
            path.extend(&template.loader_path);
            template.set_loader_path(path);
            Ok(template)
        }

        fn get_template_sources(
            &self,
            py: Python<'_>,
            template_name: Bound<'_, PyAny>,
        ) -> PyResult<Vec<Origin>> {
            if template_name.is_instance_of::<pyo3::types::PyBytes>() {
                return Err(PyTypeError::new_err(
                    "Can't mix strings and bytes in path components",
                ));
            }
            let name: String = template_name.str()?.extract()?;
            let children = self.loaders(py);
            if !children.is_empty() {
                let mut sources = Vec::new();
                for child in children {
                    sources.extend(child.get_template_sources(py, template_name.clone())?);
                }
                return Ok(sources);
            }
            if self.name(py) == "django.template.loaders.locmem.Loader" {
                return Ok(vec![Origin {
                    name: name.clone(),
                    template_name: Some(name),
                    loader: Some(self.clone()),
                    custom_source: None,
                }]);
            }
            let join = py.import("django.utils._os")?.getattr("safe_join")?;
            let mut origins = Vec::new();
            for directory in self.get_dirs(py)?.try_iter()? {
                let directory = directory?;
                match join.call1((directory, &name)) {
                    Ok(path) => origins.push(Origin {
                        name: path.extract()?,
                        template_name: Some(name.clone()),
                        loader: Some(self.clone()),
                        custom_source: None,
                    }),
                    Err(error)
                        if error.is_instance(
                            py,
                            &py.import("django.core.exceptions")?
                                .getattr("SuspiciousFileOperation")?,
                        ) => {}
                    Err(error) => return Err(error),
                }
            }
            Ok(origins)
        }

        fn get_contents(&self, py: Python<'_>, origin: PyRef<'_, Origin>) -> PyResult<String> {
            if let Some(instance) = self.external(py)? {
                let source = origin
                    .custom_source
                    .as_ref()
                    .ok_or_else(|| TemplateDoesNotExist::new_err(origin.name.clone()))?;
                return instance
                    .bind(py)
                    .call_method1("get_contents", (source.bind(py),))?
                    .extract();
            }
            if let Some(contents) = self.with_loader(py, |loader| match loader {
                Loader::LocMem(loader) => Some(loader.templates.get(&origin.name).cloned()),
                _ => None,
            }) {
                return contents.ok_or_else(|| TemplateDoesNotExist::new_err(origin.name.clone()));
            }
            let kwargs = PyDict::new(py);
            kwargs.set_item("encoding", &self.engine.file_charset)?;
            let file = py
                .import("builtins")?
                .getattr("open")?
                .call((&origin.name,), Some(&kwargs))
                .map_err(|error| {
                    if error.is_instance_of::<pyo3::exceptions::PyFileNotFoundError>(py) {
                        TemplateDoesNotExist::new_err(origin.name.clone())
                    } else {
                        error
                    }
                })?;
            let result = file.call_method0("read");
            file.call_method0("close")?;
            result?.extract()
        }
    }

    enum CompileOrigin<'a> {
        Unloaded,
        Path(&'a [usize], &'a [usize]),
        Loaded(&'a Origin),
    }

    impl CompileOrigin<'_> {
        // Cached lookups keep a relative path. Only the Python compiler
        // needs the full origin before insertion into the cache.
        fn resolve(
            self,
            engine: &Gc<Engine>,
            filename: Option<&Path>,
            name: Option<&str>,
        ) -> Option<Origin> {
            match self {
                Self::Loaded(origin) => Some(origin.clone()),
                Self::Unloaded => None,
                Self::Path(prefix, suffix) => Some(Origin {
                    name: filename?.to_string_lossy().into_owned(),
                    template_name: name.map(str::to_owned),
                    loader: (!prefix.is_empty()).then(|| LoaderView {
                        engine: engine.clone(),
                        path: [prefix, suffix].concat(),
                    }),
                    custom_source: None,
                }),
            }
        }
    }

    #[derive(Clone)]
    #[pyclass(frozen, skip_from_py_object)]
    pub struct Origin {
        #[pyo3(get)]
        name: String,
        #[pyo3(get)]
        template_name: Option<String>,
        loader: Option<LoaderView>,
        custom_source: Option<Gc<Py<PyAny>>>,
    }

    impl Origin {
        pub(crate) fn matches(&self, other: &Bound<'_, PyAny>) -> bool {
            if let Ok(other) = other.extract::<PyRef<'_, Self>>() {
                return self.name == other.name && self.loader == other.loader;
            }
            other
                .getattr("_native_origin")
                .ok()
                .and_then(|origin| {
                    origin
                        .extract::<PyRef<'_, Self>>()
                        .ok()
                        .map(|other| self.name == other.name && self.loader == other.loader)
                })
                .unwrap_or(false)
        }
    }

    #[pymethods]
    impl Origin {
        /// Compiled engines and templates don't change, so a copy shares
        /// the original, as code that copies Django's objects expects.
        fn __copy__(slf: Py<Self>) -> Py<Self> {
            slf
        }

        fn __deepcopy__(slf: Py<Self>, _memo: &Bound<'_, PyAny>) -> Py<Self> {
            slf
        }

        fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
            self.custom_source.trace(&visit)?;
            if let Some(loader) = &self.loader {
                loader.engine.trace(&visit)?;
            }
            Ok(())
        }

        fn __str__(&self) -> &str {
            &self.name
        }
        fn __repr__(&self, py: Python<'_>) -> PyResult<String> {
            Ok(format!(
                "<Origin name={}>",
                PyString::new(py, &self.name).repr()?
            ))
        }
        fn __eq__(&self, other: &Bound<'_, PyAny>) -> bool {
            self.matches(other)
        }
        #[getter]
        fn loader<'py>(&self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyAny>>> {
            let Some(view) = &self.loader else {
                return Ok(None);
            };
            let native = view.clone().into_pyobject(py)?.into_any();
            // Use the same unlocked source lookup as engine.template_loaders.
            if self.custom_source.is_some() {
                return py
                    .import("django_rusty_templates.loaders")?
                    .call_method1("wrap_loader", (native,))
                    .map(Some);
            }
            Ok(Some(native))
        }

        #[getter]
        fn loader_name(&self, py: Python<'_>) -> Option<String> {
            self.loader.as_ref().map(|view| view.name(py).into_owned())
        }
    }

    fn import_libraries(libraries: Bound<'_, PyAny>) -> PyResult<HashMap<String, Py<PyAny>>> {
        let py = libraries.py();
        let libraries: HashMap<String, String> = libraries.extract()?;
        let mut libs = HashMap::with_capacity(libraries.len());
        for (name, path) in libraries {
            let library = match py.import(&path).ok_or_isinstance_of::<PyImportError>(py)? {
                Ok(library) => library,
                Err(e) => {
                    let error = format!(
                        "Invalid template library specified. ImportError raised when trying to load '{}': {}",
                        path,
                        e.value(py)
                    );
                    return Err(InvalidTemplateLibrary::new_err(error));
                }
            };
            let Ok(library) = library
                .getattr(intern!(py, "register"))
                .ok_or_isinstance_of::<PyAttributeError>(py)?
            else {
                let error = format!("Module '{path}' does not have a variable named 'register'");
                return Err(InvalidTemplateLibrary::new_err(error));
            };
            libs.insert(name, library.unbind());
        }
        Ok(libs)
    }

    /// The compilers named by the `isolated_tags` engine option, a mapping
    /// from a library's load name (or a `builtins` module path) to the names
    /// of its tags. Every name must exist, so a typo or a renamed tag can't
    /// silently fall back to Django's parser.
    fn isolated_compilers<'a>(
        isolated_tags: &Bound<'_, PyAny>,
        libraries: &HashMap<String, Py<PyAny>>,
        builtins: impl Iterator<Item = (&'a String, &'a Py<PyAny>)> + Clone,
    ) -> PyResult<Vec<Py<PyAny>>> {
        let py = isolated_tags.py();
        let mut compilers = Vec::new();
        for item in isolated_tags
            .call_method0(intern!(py, "items"))?
            .try_iter()?
        {
            let (library_name, tag_names): (String, Bound<'_, PyAny>) = item?.extract()?;
            let library = libraries.get(&library_name).or_else(|| {
                builtins
                    .clone()
                    .find_map(|(path, library)| (*path == library_name).then_some(library))
            });
            let Some(library) = library else {
                return Err(ImproperlyConfigured::new_err(format!(
                    "isolated_tags names the template library '{library_name}', which isn't \
                     one of this engine's libraries or builtins."
                )));
            };
            if tag_names.is_instance_of::<PyString>() {
                return Err(ImproperlyConfigured::new_err(format!(
                    "isolated_tags['{library_name}'] must be a list of tag names, not a string."
                )));
            }
            let tags = library.bind(py).getattr(intern!(py, "tags"))?;
            for tag_name in tag_names.try_iter()? {
                let tag_name: String = tag_name?.extract()?;
                let Some(compiler) = tags.get_item(&tag_name).ok() else {
                    return Err(ImproperlyConfigured::new_err(format!(
                        "isolated_tags names the tag '{tag_name}', which the template library \
                         '{library_name}' doesn't register."
                    )));
                };
                if compiler
                    .getattr("rusty_requires_full_parser")
                    .is_ok_and(|value| value.is_truthy().unwrap_or(true))
                {
                    return Err(ImproperlyConfigured::new_err(format!(
                        "The '{tag_name}' tag in '{library_name}' sets \
                         rusty_requires_full_parser, so isolated_tags can't opt it in."
                    )));
                }
                compilers.push(compiler.unbind());
            }
        }
        Ok(compilers)
    }

    /// Helper function to unpack a loader tuple configuration.
    /// See <https://docs.djangoproject.com/en/stable/ref/templates/api/#django.template.Engine>
    fn unpack<'py>(loader: &Bound<'py, PyAny>) -> PyResult<(String, Bound<'py, PyAny>)> {
        let mut items = loader.try_iter()?;
        let first_item = match items.next() {
            Some(item) => item?,
            None => return Err(ImproperlyConfigured::new_err("Configuration is empty")),
        };
        let loader_path = first_item.extract::<String>().map_err(|error| {
            let configuration = ImproperlyConfigured::new_err(
                "First element of tuple configuration must be a Loader class name",
            );
            configuration.set_cause(loader.py(), Some(error));
            configuration
        })?;
        let remaining_args = items.collect::<PyResult<Vec<_>>>()?;
        if remaining_args.is_empty() && !loader_path.contains('.') {
            return Err(ImproperlyConfigured::new_err(
                "Missing second element in tuple configuration",
            ));
        }
        let remaining_args = PyTuple::new(loader.py(), remaining_args)?.into_any();
        Ok((loader_path, remaining_args))
    }

    fn get_template_loaders(
        py: Python<'_>,
        template_loaders: Bound<'_, PyIterator>,
        dirs: &Vec<PathBuf>,
    ) -> PyResult<Vec<Loader>> {
        template_loaders
            .map(|template_loader| {
                template_loader
                    .and_then(|template_loader| find_template_loader(py, template_loader, dirs))
            })
            .collect()
    }

    fn find_template_loader(
        py: Python<'_>,
        loader: Bound<'_, PyAny>,
        dirs: &Vec<PathBuf>,
    ) -> PyResult<Loader> {
        if let Ok(loader_str) = loader.extract::<String>() {
            return map_loader(py, &loader_str, None, dirs);
        }

        let (loader_path, args) = unpack(&loader).map_err(|e| {
            let invalid = ImproperlyConfigured::new_err(format!(
                "Invalid template loader: {loader}. {}",
                e.value(py),
            ));
            invalid.set_cause(py, Some(e));
            invalid
        })?;

        map_loader(py, &loader_path, Some(args), dirs)
    }

    fn map_loader(
        py: Python<'_>,
        loader_path: &str,
        args: Option<Bound<'_, PyAny>>,
        dirs: &Vec<PathBuf>,
    ) -> PyResult<Loader> {
        fn first(args: Option<Bound<'_, PyAny>>) -> PyResult<Option<Bound<'_, PyAny>>> {
            match args {
                Some(args) if args.len()? > 0 => args.get_item(0).map(Some),
                _ => Ok(None),
            }
        }
        match loader_path {
            "django.template.loaders.filesystem.Loader" => {
                let args = first(args)?;
                let uses_engine_dirs = args.is_none();
                let paths = args
                    .map(|arg| {
                        arg.try_iter()?
                            .map(|item| item?.extract::<PathBuf>())
                            .collect::<PyResult<Vec<_>>>()
                    })
                    .transpose()?
                    .unwrap_or_else(|| dirs.clone());

                Ok(Loader::FileSystem(if uses_engine_dirs {
                    FileSystemLoader::with_engine_dirs(paths)
                } else {
                    FileSystemLoader::new(paths)
                }))
            }
            "django.template.loaders.app_directories.Loader" => Ok(Loader::AppDirs(AppDirsLoader)),
            "django.template.loaders.locmem.Loader" => {
                let templates = first(args)?
                    .map(|arg| arg.extract())
                    .transpose()?
                    .unwrap_or_default();

                Ok(Loader::LocMem(LocMemLoader::new(templates)))
            }
            "django.template.loaders.cached.Loader" => {
                let nested_loaders = first(args)?
                    .ok_or_else(|| {
                        ImproperlyConfigured::new_err(
                            "django.template.loaders.cached.Loader requires a list/tuple of loaders"
                        )
                    })?
                    .try_iter()?
                    .map(|inner_loader| find_template_loader(py, inner_loader?, dirs))
                    .collect::<PyResult<Vec<_>>>()?;

                Ok(Loader::Cached(CachedLoader::new(nested_loaders)))
            }
            unknown => {
                let class = py
                    .import("django.utils.module_loading")?
                    .getattr("import_string")?
                    .call1((unknown,))
                    .map_err(|cause| {
                        let error = ImproperlyConfigured::new_err(format!(
                            "Invalid template loader class: {unknown}"
                        ));
                        error.set_cause(py, Some(cause));
                        error
                    })?;
                if !class.hasattr("get_template_sources")? || !class.hasattr("get_contents")? {
                    return Err(ImproperlyConfigured::new_err(format!(
                        "Invalid template loader class: {unknown}"
                    )));
                }
                Ok(Loader::External(Gc::new_in(
                    py,
                    ExternalLoader {
                        name: unknown.to_owned(),
                        class: class.unbind(),
                        args: args
                            .map(|args| args.extract())
                            .transpose()?
                            .unwrap_or_default(),
                        instance: GcOnceLock::new(),
                    },
                )))
            }
        }
    }

    #[derive(Debug)]
    enum SourceLookup {
        Native,
        PythonLoaders,
    }

    #[derive(Debug)]
    pub struct Engine {
        dirs: Mutex<Vec<PathBuf>>,
        app_dirs: bool,
        context_processors: Vec<String>,
        debug: AtomicBool,
        template_loaders: Mutex<Vec<Loader>>,
        source_lookup: SourceLookup,
        string_if_invalid: String,
        pub file_charset: String,
        configuration: Option<Py<PyDict>>,
        builtins: Vec<String>,
        pub template_builtins: Vec<Py<PyAny>>,
        pub autoescape: bool,
        pub django_series: (u8, u8),
        /// Django 6.2's transitional `allow_multiline_tags` option.
        pub allow_multiline_tags: bool,
        loaded_context_processors: Vec<Py<PyAny>>,
        pub libraries: HashMap<String, Py<PyAny>>,
        pub isolation: Isolation,
    }

    /// The `isolated_tags` engine option.
    #[derive(Debug)]
    pub enum Isolation {
        /// The compilers a mapping opts in, as if each set
        /// `rusty_isolated_compiler`.
        Named(Vec<Py<PyAny>>),
        /// `"auto"`: every custom compiler is tried as isolated, and a
        /// compiler that does something the isolated parser can't reproduce
        /// sends its template back to Django's parser.
        Auto,
    }

    impl Trace for Engine {
        fn trace(&self, visit: &PyVisit<'_>) -> Result<(), PyTraverseError> {
            self.configuration.trace(visit)?;
            self.template_builtins.trace(visit)?;
            self.loaded_context_processors.trace(visit)?;
            self.libraries.trace(visit)?;
            if let Isolation::Named(compilers) = &self.isolation {
                compilers.trace(visit)?;
            }
            // GC can run during a Python callback while this lock is held.
            // Omit the busy cache for this collection instead of deadlocking.
            if let Ok(loaders) = self.template_loaders.try_lock() {
                trace_loaders(&loaders, visit)?;
            }
            Ok(())
        }

        fn clear(&self) {
            fn take_caches(loaders: &mut [Loader], removed: &mut Vec<CachedLoader>) {
                for loader in loaders {
                    if let Loader::Cached(cached) = loader {
                        removed.push(CachedLoader {
                            cache: std::mem::take(&mut cached.cache),
                            cache_view: cached.cache_view.take(),
                            loaders: Vec::new(),
                        });
                        take_caches(&mut cached.loaders, removed);
                    }
                }
            }
            let mut removed = Vec::new();
            if let Ok(mut loaders) = self.template_loaders.try_lock() {
                take_caches(&mut loaders, &mut removed);
            }
            // Python finalizers may call back into a loader. Drop the removed
            // objects only after releasing its lock.
            drop(removed);
        }
    }

    fn trace_loaders(loaders: &[Loader], visit: &PyVisit<'_>) -> Result<(), PyTraverseError> {
        for loader in loaders {
            if let Loader::External(external) = loader {
                external.trace(visit)?;
            }
            if let Loader::Cached(cached) = loader {
                cached.cache_view.trace(visit)?;
                for template in cached
                    .cache
                    .values()
                    .filter_map(|entry| entry.as_ref().ok())
                {
                    template.trace(visit)?;
                }
                trace_loaders(&cached.loaders, visit)?;
            }
        }
        Ok(())
    }

    impl Engine {
        /// Whether `{% ... %}` tags may span lines, as in Django 6.2+.
        pub fn multiline_tags(&self) -> bool {
            self.django_series >= (6, 2) && self.allow_multiline_tags
        }

        /// Peek only at the first loader: later loaders cannot bypass an
        /// earlier uncached loader's search order. Misses use normal loading.
        pub(crate) fn cached_native_template(
            &self,
            py: Python<'_>,
            name: &str,
        ) -> Option<Template> {
            let loaders = self
                .template_loaders
                .lock_py_attached(py)
                .expect("loader lock is not poisoned");
            let Loader::Cached(loader) = loaders.first()? else {
                return None;
            };
            let mut template = loader.cache.get(name)?.as_ref().ok()?.clone();
            drop(loaders);
            if !template.is_native() {
                return None;
            }
            template.loader_path.insert(0, 0);
            Some(template)
        }

        pub(crate) fn debug(&self) -> bool {
            self.debug.load(Ordering::Relaxed)
        }

        pub fn dirs(&self, py: Python<'_>) -> PyResult<Vec<PathBuf>> {
            if let Some(configuration) = &self.configuration {
                return configuration
                    .bind(py)
                    .get_item("dirs")?
                    .expect("configured dirs")
                    .extract();
            }
            Ok(self
                .dirs
                .lock_py_attached(py)
                .expect("Mutex should not be poisoned")
                .clone())
        }

        #[cfg(test)]
        pub fn empty() -> Self {
            Self {
                dirs: Mutex::new(Vec::new()),
                app_dirs: false,
                context_processors: Vec::new(),
                debug: AtomicBool::new(false),
                template_loaders: Mutex::new(Vec::new()),
                source_lookup: SourceLookup::Native,
                string_if_invalid: String::new(),
                file_charset: "utf-8".to_string(),
                configuration: None,
                builtins: Vec::new(),
                template_builtins: Vec::new(),
                autoescape: false,
                django_series: (5, 2),
                allow_multiline_tags: true,
                loaded_context_processors: Vec::new(),
                isolation: Isolation::Named(Vec::new()),
                libraries: HashMap::new(),
            }
        }
    }

    pub fn get_template(
        engine: Gc<Engine>,
        py: Python<'_>,
        template_name: Cow<str>,
    ) -> PyResult<Template> {
        if template_name.contains('#') && engine.django_series >= (6, 0) {
            let (base, name) = template_name.split_once('#').expect("name contains #");
            let full = get_template(engine.clone(), py, Cow::Borrowed(base))?;
            if full.is_native() {
                if name.is_empty() {
                    return Ok(full);
                }
                let definition = full
                    .native_partials()
                    .get(name)
                    .ok_or_else(|| TemplateDoesNotExist::new_err(name.to_string()))?;
                return Ok(full.block_template(definition.nodes.clone()));
            }
            let renderer = py
                .import("django_rusty_templates.interop")?
                .getattr("compile_partial")?
                .call1((
                    template_name.as_ref(),
                    PyEngine {
                        engine: engine.clone(),
                    },
                ))?;
            return Ok(Template {
                filename: Some(PathBuf::from(
                    renderer
                        .getattr("origin")?
                        .getattr("name")?
                        .extract::<String>()?,
                )),
                template: Arc::from(renderer.getattr("source")?.extract::<String>()?),
                template_name: Some(template_name.into_owned()),
                loader_path: Vec::new(),
                custom_source: None,
                caches: TemplateCaches::default(),
                python_renderer: Some(Gc::new(renderer.unbind())),
                nodes: Gc::new(Vec::new()),
                has_inheritance: false,
                has_python_callbacks: false,
                interop_fragment: false,
                api: Api::Engine,
                owner_handle: OwnerHandle::default(),
                engine,
            });
        }
        if matches!(engine.source_lookup, SourceLookup::PythonLoaders) {
            // Use the same source walk as inheritance, outside the loader
            // lock. It compiles natively and populates the cached loader.
            let found = py
                .import("django_rusty_templates.interop")?
                .getattr("find_template")?
                .call1((PyEngine { engine }, template_name.as_ref(), py.None(), true))?;
            let template = found.get_item(0)?;
            return Ok(template.extract::<PyRef<'_, Template>>()?.clone());
        }
        let mut tried = Vec::new();
        let mut loaders = engine
            .template_loaders
            .lock_py_attached(py)
            .expect("Mutex should not be poisoned");
        let mut found = None;
        for (index, loader) in loaders.iter_mut().enumerate() {
            match loader.find_template(py, &template_name, &engine) {
                Ok(Ok(Lookup::Cached(mut template))) => {
                    template.loader_path.insert(0, index);
                    return Ok(template);
                }
                Ok(Ok(source @ Lookup::Source { .. })) => {
                    found = Some((index, source));
                    break;
                }
                Ok(Err(error)) => return Err(error),
                Err(mut e) if !e.tried.is_empty() => tried.append(&mut e.tried),
                Err(_) => {}
            }
        }
        // Compiling can run Python tag compile functions that load templates
        // from this engine, so the loaders must be unlocked while it runs.
        drop(loaders);
        if let Some((index, lookup)) = found {
            let mut template =
                lookup.into_template(py, &template_name, engine.clone(), &[index])?;
            let mut loaders = engine
                .template_loaders
                .lock_py_attached(py)
                .expect("Mutex should not be poisoned");
            let loader = &mut loaders[index];
            loader.cache_template(py, &template_name, &template, &engine)?;
            drop(loaders);
            template.loader_path.insert(0, index);
            return Ok(template);
        }
        Err(template_does_not_exist(template_name.into_owned(), tried))
    }

    /// Django's `TemplateDoesNotExist`, with `tried` listing each skipped
    /// origin and why.
    fn template_does_not_exist(template_name: String, tried: Vec<(String, String)>) -> PyErr {
        let tried = tried
            .into_iter()
            .map(|(name, reason)| {
                (
                    Origin {
                        name,
                        template_name: Some(template_name.clone()),
                        loader: None,
                        custom_source: None,
                    },
                    reason,
                )
            })
            .collect::<Vec<_>>();
        TemplateDoesNotExist::new_err((template_name, tried))
    }

    pub fn select_template(
        engine: Gc<Engine>,
        py: Python<'_>,
        template_name_list: Vec<String>,
    ) -> PyResult<Template> {
        if template_name_list.is_empty() {
            return Err(TemplateDoesNotExist::new_err("No template names provided"));
        }
        let mut not_found = Vec::new();
        for template_name in template_name_list {
            match get_template(engine.clone(), py, Cow::Owned(template_name)) {
                Ok(template) => return Ok(template),
                Err(e) if e.is_instance_of::<TemplateDoesNotExist>(py) => {
                    // Django lists each failed name once.
                    let name = e.value(py).to_string();
                    if !not_found.contains(&name) {
                        not_found.push(name);
                    }
                }
                Err(e) => return Err(e),
            }
        }
        Err(TemplateDoesNotExist::new_err(not_found.join(", ")))
    }

    #[derive(Debug)]
    #[pyclass(name = "Engine", dict)]
    pub struct PyEngine {
        pub(crate) engine: Gc<Engine>,
    }

    impl PyEngine {
        /// Whether Django's own `Engine.get_template` must load this name.
        ///
        /// It always does once a test or tool has replaced `find_template`
        /// on the engine. From Django 6.0 it also does for `name#partial`,
        /// which gives one of Django's partial templates, and once anything
        /// has asked for the Python loader objects, which it may have
        /// patched. Any other lookup is native.
        fn needs_django_get_template(
            slf: &Bound<'_, Self>,
            template_name: &Bound<'_, PyAny>,
        ) -> PyResult<bool> {
            let dict = slf.getattr(intern!(slf.py(), "__dict__"))?;
            if dict.contains(intern!(slf.py(), "find_template"))? {
                return Ok(true);
            }
            if slf.borrow().engine.django_series < (6, 0) {
                return Ok(false);
            }
            let partial = template_name
                .cast::<PyString>()
                .is_ok_and(|name| name.to_str().is_ok_and(|name| name.contains('#')));
            Ok(partial || dict.contains(intern!(slf.py(), "_template_loaders"))?)
        }
    }

    #[pymethods]
    impl PyEngine {
        /// Compiled engines and templates don't change, so a copy shares
        /// the original, as code that copies Django's objects expects.
        fn __copy__(slf: Py<Self>) -> Py<Self> {
            slf
        }

        fn __deepcopy__(slf: Py<Self>, _memo: &Bound<'_, PyAny>) -> Py<Self> {
            slf
        }

        fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
            self.engine.trace(&visit)
        }

        #[new]
        #[pyo3(signature = (dirs=None, app_dirs=false, context_processors=None, debug=false, loaders=None, string_if_invalid=String::new(), file_charset="utf-8".to_string(), libraries=None, builtins=None, autoescape=true, allow_multiline_tags=None, isolated_tags=None))]
        #[expect(
            clippy::too_many_lines,
            reason = "normalises every argument of Django's Engine.__init__"
        )]
        #[allow(clippy::too_many_arguments)] // We're matching Django's Engine __init__ signature
        pub fn new(
            py: Python<'_>,
            dirs: Option<Bound<'_, PyAny>>,
            app_dirs: bool,
            context_processors: Option<Bound<'_, PyAny>>,
            debug: bool,
            loaders: Option<Bound<'_, PyAny>>,
            string_if_invalid: String,
            file_charset: String,
            libraries: Option<Bound<'_, PyAny>>,
            builtins: Option<Bound<'_, PyAny>>,
            autoescape: bool,
            allow_multiline_tags: Option<Bound<'_, PyAny>>,
            isolated_tags: Option<Bound<'_, PyAny>>,
        ) -> PyResult<Self> {
            let configuration = PyDict::new(py);
            configuration.set_item(
                "dirs",
                dirs.as_ref()
                    .map_or_else(|| PyList::empty(py).into_any(), Clone::clone),
            )?;
            configuration.set_item(
                "context_processors",
                context_processors
                    .as_ref()
                    .map_or_else(|| PyList::empty(py).into_any(), Clone::clone),
            )?;
            configuration.set_item(
                "libraries",
                libraries
                    .as_ref()
                    .map_or_else(|| PyDict::new(py).into_any(), Clone::clone),
            )?;
            let builtin_names = PyList::new(
                py,
                [
                    "django.template.defaulttags",
                    "django.template.defaultfilters",
                    "django.template.loader_tags",
                ],
            )?;
            if let Some(builtins) = &builtins {
                for builtin in builtins.try_iter()? {
                    builtin_names.append(builtin?)?;
                }
            }
            configuration.set_item("builtins", builtin_names)?;
            let configured_loaders = match &loaders {
                Some(loaders) => loaders.clone(),
                None => {
                    let inner = PyList::new(py, ["django.template.loaders.filesystem.Loader"])?;
                    if app_dirs {
                        inner.append("django.template.loaders.app_directories.Loader")?;
                    }
                    let outer = PyList::empty(py);
                    outer.append(("django.template.loaders.cached.Loader", inner))?;
                    outer.into_any()
                }
            };
            configuration.set_item("loaders", configured_loaders)?;
            let dirs = match dirs {
                Some(dirs) => dirs.extract()?,
                None => Vec::new(),
            };

            let mut processors = vec!["django.template.context_processors.csrf".to_string()];
            if let Some(context_processors) = context_processors {
                processors.append(&mut context_processors.extract()?);
            }

            let import_string =
                IMPORT_STRING.import(py, "django.utils.module_loading", "import_string")?;
            let loaded_context_processors = processors
                .iter()
                .map(|name| import_string.call1((name,)).map(pyo3::Bound::unbind))
                .collect::<PyResult<Vec<_>>>()?;

            let template_loaders = match loaders {
                Some(_) if app_dirs => {
                    let err = ImproperlyConfigured::new_err(
                        "app_dirs must not be set when loaders is defined.",
                    );
                    return Err(err);
                }
                Some(loaders) => get_template_loaders(py, loaders.try_iter()?, &dirs)?,
                None => {
                    let filesystem_loader =
                        Loader::FileSystem(FileSystemLoader::with_engine_dirs(dirs.clone()));
                    let appdirs_loader = Loader::AppDirs(AppDirsLoader);
                    let loaders = if app_dirs {
                        vec![filesystem_loader, appdirs_loader]
                    } else {
                        vec![filesystem_loader]
                    };
                    let cached_loader = Loader::Cached(CachedLoader::new(loaders));
                    vec![cached_loader]
                }
            };
            let libraries = match libraries {
                None => HashMap::new(),
                Some(libraries) => import_libraries(libraries)?,
            };
            let builtins: Vec<String> = configuration
                .get_item("builtins")?
                .expect("configured builtins")
                .extract()?;
            let template_builtins = builtins
                .iter()
                .map(|module| {
                    py.import(module.as_str())?
                        .getattr("register")
                        .map(Bound::unbind)
                })
                .collect::<PyResult<Vec<_>>>()?;
            let isolation = match isolated_tags {
                None => Isolation::Named(Vec::new()),
                Some(isolated_tags) => {
                    if let Ok(value) = isolated_tags.cast::<PyString>() {
                        if value.to_str()? != "auto" {
                            return Err(ImproperlyConfigured::new_err(
                                "isolated_tags must be \"auto\" or a mapping from a template \
                                 library to a list of its tag names.",
                            ));
                        }
                        Isolation::Auto
                    } else {
                        Isolation::Named(isolated_compilers(
                            &isolated_tags,
                            &libraries,
                            builtins.iter().zip(&template_builtins),
                        )?)
                    }
                }
            };
            let version = py.import("django")?.getattr("VERSION")?;
            let django_series = (
                version.get_item(0)?.extract()?,
                version.get_item(1)?.extract()?,
            );
            let allow_multiline_tags = match allow_multiline_tags {
                None => true,
                // Django added the option in 6.2; older Engines reject it.
                Some(_) if django_series < (6, 2) => {
                    return Err(PyTypeError::new_err(
                        "Engine.__init__() got an unexpected keyword argument \
                         'allow_multiline_tags'",
                    ));
                }
                Some(value) => {
                    py.import("django_rusty_templates.diagnostics")?
                        .getattr("warn_allow_multiline_tags")?
                        .call0()?;
                    value.is_truthy()?
                }
            };
            let engine = Engine {
                django_series,
                allow_multiline_tags,
                dirs: Mutex::new(dirs),
                app_dirs,
                context_processors: processors,
                debug: AtomicBool::new(debug),
                source_lookup: if template_loaders.iter().any(Loader::has_external) {
                    SourceLookup::PythonLoaders
                } else {
                    SourceLookup::Native
                },
                template_loaders: template_loaders.into(),
                string_if_invalid,
                file_charset,
                configuration: Some(configuration.unbind()),
                builtins,
                template_builtins,
                autoescape,
                loaded_context_processors,
                libraries,
                isolation,
            };
            Ok(Self {
                engine: Gc::new(engine),
            })
        }

        /// Return a compiled Template object for the given template name,
        /// handling template inheritance recursively.
        ///
        /// See <https://docs.djangoproject.com/en/stable/ref/templates/api/#django.template.Engine.get_template>
        #[pyo3(signature = (template_name))]
        fn get_template<'py>(
            slf: Bound<'py, Self>,
            template_name: Option<Bound<'py, PyAny>>,
        ) -> PyResult<Bound<'py, PyAny>> {
            let py = slf.py();
            let template_name = template_name.unwrap_or_else(|| py.None().into_bound(py));
            if Self::needs_django_get_template(&slf, &template_name)? {
                return py
                    .import("django_rusty_templates")?
                    .getattr("_django_get_template")?
                    .call1((slf, template_name));
            }
            slf.borrow()
                .get_template_native(py, Some(template_name))?
                .into_pyobject(py)
                .map(Bound::into_any)
        }

        /// `get_template` for the `RustyTemplates` backend: a native
        /// template comes back as a backend template, which renders a dict.
        fn _backend_get_template<'py>(
            slf: Bound<'py, Self>,
            template_name: Bound<'py, PyAny>,
        ) -> PyResult<Bound<'py, PyAny>> {
            let py = slf.py();
            if Self::needs_django_get_template(&slf, &template_name)? {
                // This template may be the loader cache's own object.
                let template = Self::get_template(slf, Some(template_name))?;
                return match template.extract::<PyRef<'_, Template>>() {
                    Ok(native) => native._for_backend().into_pyobject(py).map(Bound::into_any),
                    Err(_) => Ok(template),
                };
            }
            let mut template = slf.borrow().get_template_native(py, Some(template_name))?;
            template.api = Api::Backend;
            template.into_pyobject(py).map(Bound::into_any)
        }

        /// `from_string` for the `RustyTemplates` backend.
        fn _backend_from_string(&self, template_code: Bound<'_, PyString>) -> PyResult<Template> {
            let mut template = self.from_string(template_code)?;
            template.api = Api::Backend;
            Ok(template)
        }

        #[pyo3(signature = (template_name))]
        pub fn get_template_native(
            &self,
            py: Python<'_>,
            template_name: Option<Bound<'_, PyAny>>,
        ) -> PyResult<Template> {
            let template_name = template_name.unwrap_or_else(|| py.None().into_bound(py));
            let name = template_name.extract::<String>().ok();
            let Some(name) =
                name.filter(|name| !name.split('#').next().unwrap_or_default().is_empty())
            else {
                return Err(TemplateDoesNotExist::new_err((template_name.unbind(),)));
            };
            get_template(self.engine.clone(), py, Cow::Owned(name))
        }

        #[pyo3(signature = (name, dirs=None, skip=None))]
        fn find_template<'py>(
            slf: Bound<'py, Self>,
            name: Bound<'py, PyAny>,
            dirs: Option<Bound<'py, PyAny>>,
            skip: Option<Bound<'py, PyAny>>,
        ) -> PyResult<Bound<'py, PyAny>> {
            let _ = dirs;
            slf.py()
                .import("django_rusty_templates.interop")?
                .getattr("find_template")?
                .call1((slf, name, skip))
        }

        #[pyo3(signature = (source, origin, name, native=false))]
        fn _compile_loaded_template<'py>(
            &self,
            py: Python<'py>,
            source: &str,
            origin: Bound<'py, PyAny>,
            name: &str,
            native: bool,
        ) -> PyResult<Bound<'py, PyAny>> {
            let loader = origin.getattr("loader")?.getattr("_native")?;
            let loader = loader.extract::<PyRef<'_, LoaderView>>()?;
            let original = origin.getattr("_native_origin")?;
            let original = original.extract::<PyRef<'_, Origin>>()?;
            let mut template = Template::compile(
                py,
                source,
                Some(PathBuf::from(&original.name)),
                Some(name.to_owned()),
                self.engine.clone(),
                CompileOrigin::Loaded(&original),
            )?;
            template.custom_source.clone_from(&original.custom_source);
            template.loader_path.clone_from(&loader.path);
            if let Some(renderer) = &template.python_renderer {
                renderer.bind(py).call_method1("bind_origin", (origin,))?;
                if !native {
                    return Ok(renderer.bind(py).clone());
                }
            }
            template.into_pyobject(py).map(Bound::into_any)
        }

        fn select_template<'py>(
            slf: Bound<'py, Self>,
            names: Bound<'py, PyAny>,
        ) -> PyResult<Bound<'py, PyAny>> {
            let py = slf.py();
            if slf.borrow().engine.django_series >= (6, 0) {
                let template = py
                    .import("django_rusty_templates")?
                    .getattr("_django_select_template")?
                    .call1((slf, names))?;
                if let Ok(native) = template.extract::<PyRef<'_, Template>>() {
                    return native._django_template(py);
                }
                return Ok(template);
            }
            // Django iterates whatever it's given, so a string is tried one
            // character at a time.
            let names = names
                .try_iter()?
                .map(|name| name?.extract())
                .collect::<PyResult<Vec<String>>>()?;
            slf.borrow()
                .select_template_native(py, names)?
                .into_pyobject(py)
                .map(Bound::into_any)
        }

        /// Given a list of template names, return the first that can be loaded.
        ///
        /// See <https://docs.djangoproject.com/en/stable/ref/templates/api/#django.template.Engine.select_template>
        #[pyo3(name = "_select_template_native")]
        pub fn select_template_native(
            &self,
            py: Python<'_>,
            template_name_list: Vec<String>,
        ) -> PyResult<Template> {
            select_template(self.engine.clone(), py, template_name_list)
        }

        /// Inspect native compilation without compiling a Python fallback tree.
        /// Custom tag libraries can execute registration code during inspection.
        #[pyo3(signature = (source, template_name=None))]
        fn explain_template<'py>(
            &self,
            py: Python<'py>,
            source: &str,
            template_name: Option<String>,
        ) -> PyResult<Bound<'py, PyDict>> {
            let report = PyDict::new(py);
            report.set_item("mode", "native")?;
            for key in ["reason", "tag", "span", "line"] {
                report.set_item(key, py.None())?;
            }
            let mut parser = Parser::new(
                py,
                TemplateString(source),
                self.engine.clone(),
                template_name.as_deref(),
            );
            parser.emit_warnings = false;
            parser.inspect_only = true;
            let unimplemented = match parser.parse() {
                Ok(_) => None,
                Err(crate::parse::PyParseError::Unimplemented(error)) => {
                    Some((error.fallback(), error.to_string()))
                }
                Err(crate::parse::PyParseError::PyErr(error))
                    if error.is_instance_of::<PyNotImplementedError>(py) =>
                {
                    Some((Fallback::Unsupported, error.value(py).to_string()))
                }
                Err(error) => {
                    return Err(canonical_parse_error(
                        py,
                        error,
                        self.engine.clone(),
                        source,
                        None,
                        None,
                    ));
                }
            };
            if let Some((fallback, reason)) = unimplemented {
                let mode = match fallback {
                    Fallback::Django => "hybrid",
                    Fallback::Unsupported => "unsupported",
                };
                report.set_item("mode", mode)?;
                report.set_item("reason", reason)?;
                if let Some(at) = parser.last_tag {
                    let token = TemplateString(source).content(at);
                    report.set_item("tag", token)?;
                    report.set_item("span", (at.0, at.1))?;
                    report.set_item(
                        "line",
                        source[..at.0].bytes().filter(|b| *b == b'\n').count() + 1,
                    )?;
                }
            }
            Ok(report)
        }

        #[pyo3(signature = (source, callbacks, template_name=None, filename=None))]
        fn _compile_interop_region(
            &self,
            py: Python<'_>,
            source: String,
            callbacks: Vec<(usize, usize, Py<PyAny>)>,
            template_name: Option<String>,
            filename: Option<PathBuf>,
        ) -> PyResult<Template> {
            let mut parser = Parser::new(
                py,
                TemplateString(&source),
                self.engine.clone(),
                template_name.as_deref(),
            );
            parser.source = crate::parse::Source::InteropRegion;
            for (start, end, node) in callbacks {
                if start >= end
                    || end > source.len()
                    || !source.is_char_boundary(start)
                    || !source.is_char_boundary(end)
                {
                    return Err(PyValueError::new_err("Invalid interop node source span"));
                }
                parser
                    .python_nodes
                    .insert(start, (end, crate::parse::PythonNode(Gc::new(node))));
            }
            let nodes = parser.parse().map_err(|error| {
                if parser.compiler_parser.as_ref().is_some_and(|compiler| {
                    compiler
                        .bind(py)
                        .getattr("compiler_failed")
                        .is_ok_and(|failed| failed.extract::<bool>().unwrap_or(true))
                }) {
                    return native_parse_error(error, &source, filename.as_deref());
                }
                canonical_parse_error(
                    py,
                    error,
                    self.engine.clone(),
                    &source,
                    filename.as_deref(),
                    template_name.as_deref(),
                )
            })?;
            let has_python_callbacks =
                parser.compiler_parser.is_some() || !parser.python_nodes.is_empty();
            Ok(Template {
                api: Api::Engine,
                template: Arc::from(source),
                filename,
                template_name,
                nodes: Gc::new(nodes),
                engine: self.engine.clone(),
                loader_path: Vec::new(),
                custom_source: None,
                caches: TemplateCaches::default(),
                python_renderer: None,
                has_inheritance: false,
                has_python_callbacks,
                interop_fragment: true,
                owner_handle: OwnerHandle::default(),
            })
        }

        fn _syntax_diagnostic(
            &self,
            py: Python<'_>,
            source: &str,
            filename: Option<PathBuf>,
            template_name: Option<String>,
        ) -> Option<String> {
            let mut parser = Parser::new(
                py,
                TemplateString(source),
                self.engine.clone(),
                template_name.as_deref(),
            );
            parser.emit_warnings = false;
            parser.inspect_only = true;
            let parsed = parser.parse();
            match parsed {
                Ok(_) | Err(crate::parse::PyParseError::Unimplemented(_)) => None,
                Err(crate::parse::PyParseError::PyErr(error))
                    if error.is_instance_of::<PyNotImplementedError>(py) =>
                {
                    None
                }
                Err(error) => {
                    // Django already rejected this source in the compatibility
                    // parser. Attach the native explanation without validating
                    // again or invoking arbitrary compilers a second time.
                    let error = native_parse_error(error, source, filename.as_deref());
                    Some(error.value(py).to_string())
                }
            }
        }

        #[allow(clippy::wrong_self_convention)] // We're implementing a Django interface
        pub fn from_string(&self, template_code: Bound<'_, PyString>) -> PyResult<Template> {
            Template::new_from_string(
                template_code.py(),
                template_code.extract()?,
                self.engine.clone(),
            )
        }

        /// A variable fragment of a mixed template; see `Template::interop_fragment`.
        fn _from_string_fragment(&self, template_code: Bound<'_, PyString>) -> PyResult<Template> {
            let mut template = Template::new_from_string(
                template_code.py(),
                template_code.extract()?,
                self.engine.clone(),
            )?;
            template.interop_fragment = true;
            Ok(template)
        }

        /// Preserve Django's direct Template constructor metadata in conformance tests.
        fn _from_string(
            &self,
            py: Python<'_>,
            source: &str,
            filename: Option<PathBuf>,
            template_name: Option<String>,
        ) -> PyResult<Template> {
            Template::compile(
                py,
                source,
                filename,
                template_name,
                self.engine.clone(),
                CompileOrigin::Unloaded,
            )
        }

        /// Render the template specified by `template_name` with the given context.
        /// For use in Django's test suite.
        #[pyo3(signature = (template_name, context=None))]
        pub fn render_to_string(
            &self,
            py: Python<'_>,
            template_name: Bound<'_, PyAny>,
            context: Option<Bound<'_, PyAny>>,
        ) -> PyResult<String> {
            let template = if template_name.is_instance_of::<PyList>()
                || template_name.is_instance_of::<PyTuple>()
            {
                self.select_template_native(py, template_name.extract()?)?
            } else {
                get_template(
                    self.engine.clone(),
                    py,
                    Cow::Owned(template_name.extract::<String>()?),
                )?
            };

            template.py_render(py, context, None)
        }

        fn __repr__(&self, py: Python<'_>) -> PyResult<String> {
            let configuration = self
                .engine
                .configuration
                .as_ref()
                .expect("Python engines have configuration")
                .bind(py);
            let mut parts = vec!["<Engine:".to_string()];
            let dirs = configuration.get_item("dirs")?.expect("configured dirs");
            if dirs.is_truthy()? {
                parts.push(format!("dirs={}", dirs.repr()?));
            }
            parts.push(format!(
                "app_dirs={}",
                if self.engine.app_dirs {
                    "True"
                } else {
                    "False"
                }
            ));
            let processors = configuration
                .get_item("context_processors")?
                .expect("configured processors");
            if processors.is_truthy()? {
                parts.push(format!("context_processors={}", processors.repr()?));
            }
            parts.push(format!(
                "debug={}",
                if self.debug() { "True" } else { "False" }
            ));
            parts.push(format!(
                "loaders={}",
                configuration
                    .get_item("loaders")?
                    .expect("configured loaders")
                    .repr()?
            ));
            parts.push(format!(
                "string_if_invalid={}",
                PyString::new(py, &self.engine.string_if_invalid).repr()?
            ));
            parts.push(format!(
                "file_charset={}",
                PyString::new(py, &self.engine.file_charset).repr()?
            ));
            for name in ["libraries", "builtins"] {
                let value = configuration.get_item(name)?.expect("configured option");
                if value.is_truthy()? {
                    parts.push(format!("{name}={}", value.repr()?));
                }
            }
            parts.push(format!(
                "autoescape={}>",
                if self.engine.autoescape {
                    "True"
                } else {
                    "False"
                }
            ));
            Ok(parts.join(" "))
        }

        #[getter]
        pub fn dirs<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
            self.engine
                .configuration
                .as_ref()
                .expect("Python engines have configuration")
                .bind(py)
                .get_item("dirs")?
                .ok_or_else(|| PyAttributeError::new_err("dirs"))
        }

        #[setter]
        pub fn set_dirs(&self, py: Python<'_>, dirs: Bound<'_, PyAny>) -> PyResult<()> {
            *self
                .engine
                .dirs
                .lock_py_attached(py)
                .expect("Mutex should not be poisoned") = dirs.extract()?;
            self.engine
                .configuration
                .as_ref()
                .expect("Python engines have configuration")
                .bind(py)
                .set_item("dirs", dirs)
        }

        #[getter]
        pub fn app_dirs(&self) -> bool {
            self.engine.app_dirs
        }

        #[getter]
        pub fn context_processors(&self) -> &Vec<String> {
            &self.engine.context_processors
        }

        #[getter]
        pub fn debug(&self) -> bool {
            self.engine.debug.load(Ordering::Relaxed)
        }

        #[setter]
        pub fn set_debug(&self, debug: bool) {
            self.engine.debug.store(debug, Ordering::Relaxed);
        }

        #[getter]
        fn template_loaders(slf: Bound<'_, Self>) -> PyResult<Bound<'_, PyList>> {
            let py = slf.py();
            let dict = slf.getattr("__dict__")?;
            if let Ok(loaders) = dict.get_item("_template_loaders") {
                return Ok(loaders.cast_into::<PyList>()?);
            }
            let engine = slf.borrow().engine.clone();
            let count = engine
                .template_loaders
                .lock_py_attached(py)
                .expect("Mutex should not be poisoned")
                .len();
            let wrap = py
                .import("django_rusty_templates.loaders")?
                .getattr("wrap_loader")?;
            let loaders = PyList::empty(py);
            for index in 0..count {
                loaders.append(wrap.call1((LoaderView {
                    engine: engine.clone(),
                    path: vec![index],
                },))?)?;
            }
            dict.set_item("_template_loaders", &loaders)?;
            Ok(loaders)
        }

        #[getter]
        pub fn template_context_processors<'py>(
            &self,
            py: Python<'py>,
        ) -> PyResult<Bound<'py, PyTuple>> {
            PyTuple::new(
                py,
                self.engine
                    .loaded_context_processors
                    .iter()
                    .map(|processor| processor.bind(py)),
            )
        }

        #[getter]
        pub fn string_if_invalid(&self) -> &str {
            &self.engine.string_if_invalid
        }

        #[getter]
        pub fn file_charset(&self) -> String {
            self.engine.file_charset.clone()
        }

        #[getter]
        pub fn builtins(&self) -> &Vec<String> {
            &self.engine.builtins
        }

        #[getter]
        pub fn template_builtins<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyList>> {
            PyList::new(
                py,
                self.engine
                    .template_builtins
                    .iter()
                    .map(|library| library.bind(py)),
            )
        }

        #[getter]
        pub fn template_libraries<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
            let dict = PyDict::new(py);
            for (key, value) in &self.engine.libraries {
                dict.set_item(key, value.bind(py))?;
            }
            Ok(dict)
        }

        #[getter]
        pub fn autoescape(&self) -> bool {
            self.engine.autoescape
        }

        #[getter]
        pub fn allow_multiline_tags(&self) -> bool {
            self.engine.allow_multiline_tags
        }

        #[getter]
        pub fn libraries<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
            if let Some(configuration) = &self.engine.configuration {
                return Ok(configuration
                    .bind(py)
                    .get_item("libraries")?
                    .expect("configured libraries")
                    .cast_into::<PyDict>()?);
            }
            let dict = PyDict::new(py);
            for (key, value) in &self.engine.libraries {
                dict.set_item(key, value.bind(py))?;
            }
            Ok(dict)
        }
    }

    struct InspectionNodes(GcOnceLock<Py<PyAny>>);

    impl Trace for InspectionNodes {
        fn trace(&self, visit: &PyVisit<'_>) -> Result<(), PyTraverseError> {
            self.0.trace(visit)
        }
    }

    impl std::fmt::Debug for InspectionNodes {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("InspectionNodes")
        }
    }

    /// Views of a template's nodes that are built on first use. Clones of a
    /// template share them; a template with different nodes needs fresh ones.
    ///
    /// They live in one GC container, not one each: every template pays for
    /// the containers whether or not it ever fills them, and every clone of a
    /// template takes a reference to each.
    #[derive(Debug)]
    struct NodeCaches {
        inspection_nodes: InspectionNodes,
        django_renderer: InspectionNodes,
        fallback_blocks: InspectionNodes,
        string_inputs: OnceLock<Option<crate::render::live::StringInputs>>,
        native_blocks: OnceLock<HashMap<String, Gc<Vec<TokenTree>>>>,
        partial_data: InspectionNodes,
    }

    impl NodeCaches {
        fn new(partial_data: InspectionNodes) -> Self {
            Self {
                inspection_nodes: InspectionNodes(GcOnceLock::new()),
                django_renderer: InspectionNodes(GcOnceLock::new()),
                fallback_blocks: InspectionNodes(GcOnceLock::new()),
                string_inputs: OnceLock::new(),
                native_blocks: OnceLock::new(),
                partial_data,
            }
        }
    }

    impl Trace for NodeCaches {
        fn trace(&self, visit: &PyVisit<'_>) -> Result<(), PyTraverseError> {
            self.inspection_nodes.trace(visit)?;
            self.django_renderer.trace(visit)?;
            self.fallback_blocks.trace(visit)?;
            self.native_blocks.trace(visit)?;
            self.partial_data.trace(visit)
        }
    }

    #[derive(Debug, Clone)]
    struct TemplateCaches {
        nodes: Gc<NodeCaches>,
        /// Kept apart because a block's detached body shares its owner's
        /// partial definitions but none of the other views.
        native_partials: Gc<OnceLock<HashMap<String, PartialDefinition>>>,
    }

    impl TemplateCaches {
        fn new(partial_data: InspectionNodes) -> Self {
            Self {
                nodes: Gc::new(NodeCaches::new(partial_data)),
                native_partials: Gc::new(OnceLock::new()),
            }
        }
    }

    impl Default for TemplateCaches {
        fn default() -> Self {
            Self::new(InspectionNodes(GcOnceLock::new()))
        }
    }

    impl std::ops::Deref for TemplateCaches {
        type Target = NodeCaches;

        fn deref(&self) -> &NodeCaches {
            &self.nodes
        }
    }

    impl Trace for TemplateCaches {
        fn trace(&self, visit: &PyVisit<'_>) -> Result<(), PyTraverseError> {
            self.nodes.trace(visit)?;
            self.native_partials.trace(visit)
        }
    }

    /// The GC handle a top-level render gives nodes as their owning template.
    ///
    /// Building one copies the template into a new GC container, which cost
    /// a clone, an allocation and a deallocation on every render. It is now
    /// built once and shared by later clones, such as each `get_template` from
    /// a cached loader. The template inside the handle has an empty handle of
    /// its own, so no template refers to itself.
    struct OwnerHandle(GcOnceLock<Gc<Template>>);

    impl Default for OwnerHandle {
        fn default() -> Self {
            Self(GcOnceLock::new())
        }
    }

    impl Clone for OwnerHandle {
        fn clone(&self) -> Self {
            self.0.get().map_or_else(Self::default, |handle| {
                Self(GcOnceLock::with_value(handle.clone()))
            })
        }
    }

    impl std::fmt::Debug for OwnerHandle {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("OwnerHandle")
        }
    }

    impl Trace for OwnerHandle {
        fn trace(&self, visit: &PyVisit<'_>) -> Result<(), PyTraverseError> {
            self.0.trace(visit)
        }
    }

    /// Which of Django's two template APIs a `Template` serves.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Api {
        /// `Engine.get_template`: renders a `Context`.
        Engine,
        /// The `RustyTemplates` backend: renders a dict.
        Backend,
    }

    #[derive(Debug, Clone)]
    #[pyclass(skip_from_py_object)]
    pub struct Template {
        pub filename: Option<PathBuf>,
        pub template: Arc<str>,
        pub nodes: Gc<Vec<TokenTree>>,
        pub engine: Gc<Engine>,
        pub template_name: Option<String>,
        pub loader_path: Vec<usize>,
        custom_source: Option<Gc<Py<PyAny>>>,
        caches: TemplateCaches,
        has_inheritance: bool,
        has_python_callbacks: bool,
        python_renderer: Option<Gc<Py<PyAny>>>,
        /// A fragment of a mixed template. In debug mode its errors keep the
        /// fragment's span for the interop node to map onto the full template,
        /// instead of debug data for the fragment's own source.
        interop_fragment: bool,
        /// Handed out by the `RustyTemplates` backend, whose templates take
        /// a dict, as Django's backend templates do.
        api: Api,
        owner_handle: OwnerHandle,
    }

    impl Trace for Template {
        fn trace(&self, visit: &PyVisit<'_>) -> Result<(), PyTraverseError> {
            self.engine.trace(visit)?;
            self.nodes.trace(visit)?;
            self.caches.trace(visit)?;
            self.custom_source.trace(visit)?;
            self.python_renderer.trace(visit)?;
            self.owner_handle.trace(visit)
        }
    }

    fn native_parse_error(
        error: crate::parse::PyParseError,
        source: &str,
        filename: Option<&Path>,
    ) -> PyErr {
        match error.try_into_parse_error() {
            Ok(error) => {
                if let Some(filename) = filename {
                    TemplateSyntaxError::with_source_code(
                        error.into(),
                        miette::NamedSource::new(filename.to_string_lossy(), source.to_string()),
                    )
                } else {
                    TemplateSyntaxError::with_source_code(error.into(), source.to_string())
                }
            }
            Err(error) => error,
        }
    }

    fn canonical_parse_error(
        py: Python<'_>,
        error: crate::parse::PyParseError,
        engine: Gc<Engine>,
        source: &str,
        filename: Option<&Path>,
        template_name: Option<&str>,
    ) -> PyErr {
        if let crate::parse::PyParseError::PyErr(ref error) = error
            && (!error.is_instance_of::<PyException>(py)
                || error
                    .value(py)
                    .hasattr("_rusty_compiler_error")
                    .unwrap_or(false))
        {
            return error.clone_ref(py);
        }
        let native = native_parse_error(error, source, filename);
        let validation = (|| -> PyResult<()> {
            py.import("django_rusty_templates.diagnostics")?
                .getattr("validate_syntax")?
                .call1((
                    source,
                    PyEngine { engine },
                    filename.map(|filename| filename.to_string_lossy().into_owned()),
                    template_name,
                ))?;
            Ok(())
        })();
        match validation {
            Err(error) => {
                if !error.is_instance_of::<PyException>(py) {
                    return error;
                }
                let diagnostic = native.value(py).to_string();
                let _ = error.value(py).setattr("rusty_diagnostic", &diagnostic);
                let _ = error.value(py).call_method1("add_note", (diagnostic,));
                error
            }
            Ok(()) => native,
        }
    }

    impl Template {
        fn compile(
            py: Python<'_>,
            template: &str,
            filename: Option<PathBuf>,
            template_name: Option<String>,
            engine: Gc<Engine>,
            compile_origin: CompileOrigin<'_>,
        ) -> PyResult<Self> {
            let mut parser = Parser::new(
                py,
                TemplateString(template),
                engine.clone(),
                template_name.as_deref(),
            );
            parser.warning_origin = filename
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned());
            let mut python_renderer = None;
            let parsed = parser.parse();
            let nodes = match parsed {
                Ok(nodes) => nodes,
                Err(crate::parse::PyParseError::Unimplemented(error))
                    if error.fallback() == Fallback::Django =>
                {
                    crate::fallbacks::record("parser", "django");
                    let origin = compile_origin.resolve(
                        &engine,
                        filename.as_deref(),
                        template_name.as_deref(),
                    );
                    python_renderer = Some(Gc::new(
                        py.import("django_rusty_templates.interop")?
                            .getattr("compile_template")?
                            .call1((
                                template,
                                PyEngine {
                                    engine: engine.clone(),
                                },
                                filename
                                    .as_ref()
                                    .map(|path| path.to_string_lossy().into_owned()),
                                template_name.as_deref(),
                                origin,
                            ))?
                            .unbind(),
                    ));
                    Vec::new()
                }
                Err(error) => {
                    if let Some(compiler) = &parser.compiler_parser {
                        let native = native_parse_error(error, template, filename.as_deref());
                        if !native.is_instance_of::<PyException>(py)
                            || compiler
                                .bind(py)
                                .getattr("compiler_failed")?
                                .extract::<bool>()?
                            || native.value(py).hasattr("_rusty_compiler_error")?
                        {
                            return Err(native);
                        }
                        return Err(PyErr::from_value(
                            compiler
                                .bind(py)
                                .call_method1("canonical_error", (native.value(py),))?,
                        ));
                    }
                    return Err(canonical_parse_error(
                        py,
                        error,
                        engine,
                        template,
                        filename.as_deref(),
                        template_name.as_deref(),
                    ));
                }
            };
            let partial_data = InspectionNodes(GcOnceLock::new());
            if let Some(compiler) = &parser.compiler_parser {
                partial_data.0.get_or_try_init(py, || {
                    compiler.bind(py).getattr("extra_data").map(Bound::unbind)
                })?;
            }
            let has_python_callbacks =
                parser.compiler_parser.is_some() || !parser.python_nodes.is_empty();
            Ok(Self {
                template: Arc::from(template),
                filename,
                template_name,
                loader_path: Vec::new(),
                custom_source: None,
                caches: TemplateCaches::new(partial_data),
                python_renderer,
                has_inheritance: Self::nodes_have_inheritance(&nodes),
                has_python_callbacks,
                interop_fragment: false,
                api: Api::Engine,
                owner_handle: OwnerHandle::default(),
                nodes: Gc::new(nodes),
                engine,
            })
        }

        pub fn new(
            py: Python<'_>,
            template: &str,
            filename: PathBuf,
            template_name: &str,
            engine: Gc<Engine>,
            loader_path: (&[usize], &[usize]),
        ) -> PyResult<Self> {
            Self::compile(
                py,
                template,
                Some(filename),
                Some(template_name.to_string()),
                engine,
                CompileOrigin::Path(loader_path.0, loader_path.1),
            )
        }

        pub fn new_from_string(
            py: Python<'_>,
            template: String,
            engine: Gc<Engine>,
        ) -> PyResult<Self> {
            Self::compile(py, &template, None, None, engine, CompileOrigin::Unloaded)
        }

        pub fn render(&self, py: Python<'_>, context: &mut Context) -> RenderResult<'_> {
            self.with_render_scope(py, context, |context| self.render_chain(py, context))
        }

        pub(crate) fn render_into(
            &self,
            py: Python<'_>,
            context: &mut Context,
            output: &mut String,
        ) -> crate::render::RenderIntoResult {
            self.with_render_scope(py, context, |context| {
                self.render_chain_into(py, context, output)
            })
        }

        pub(crate) fn render_shared_into(
            owner: &Gc<Self>,
            py: Python<'_>,
            context: &mut Context,
            output: &mut String,
        ) -> crate::render::RenderIntoResult {
            owner.with_render_scope(py, context, |context| {
                owner.render_chain_with_owner_into(py, context, output, Some(owner))
            })
        }

        fn with_render_scope<T>(
            &self,
            py: Python<'_>,
            context: &mut Context,
            render: impl FnOnce(&mut Context) -> Result<T, PyRenderError>,
        ) -> Result<T, PyRenderError> {
            let previous_stack = context.render_stack.enter()?;
            let previous_blocks = std::mem::take(&mut context.inheritance_blocks);
            let previous_history = std::mem::take(&mut context.inheritance_history);
            let previous_root = context.root_template.clone();
            let previous_cycles = std::mem::take(&mut context.cycle_indices);
            let previous_instrument = std::mem::replace(&mut context.instrument_render, true);
            let callback_scope = if self.has_python_callbacks {
                context
                    .formatting_context
                    .as_ref()
                    .map(|live| {
                        py.import("django_rusty_templates.compiler")?
                            .getattr("begin_render")?
                            .call1((live.bind(py), Py::new(py, self.clone())?))
                    })
                    .transpose()
            } else {
                Ok(None)
            };
            // A failure to open or close the callback scope is reported only
            // after the state taken above is back in place.
            let result = match callback_scope {
                Ok(scope) => {
                    let result = render(context);
                    match scope.map(|scope| scope.call_method0("close")) {
                        Some(Err(error)) if result.is_ok() => Err(error.into()),
                        _ => result,
                    }
                }
                Err(error) => Err(error.into()),
            };
            context.inheritance_blocks = previous_blocks;
            context.inheritance_history = previous_history;
            context.root_template = previous_root;
            context.cycle_indices = previous_cycles;
            context.instrument_render = previous_instrument;
            context.render_stack.leave(previous_stack);
            result
        }

        /// A different loader path is a different template to its renders.
        pub(crate) fn set_loader_path(&mut self, path: Vec<usize>) {
            self.loader_path = path;
            self.owner_handle = OwnerHandle::default();
        }

        /// This template as a GC handle, built on first use.
        pub(crate) fn owner_handle(&self, py: Python<'_>) -> &Gc<Self> {
            let handle = self.owner_handle.0.get_or_try_init(py, || {
                Ok::<_, std::convert::Infallible>(Gc::new(Self {
                    owner_handle: OwnerHandle::default(),
                    ..self.clone()
                }))
            });
            match handle {
                Ok(handle) => handle,
            }
        }

        /// An include can use native bindings only if neither its body
        /// nor a template signal can observe the Django context.
        pub(crate) fn can_shadow_include(&self, py: Python<'_>) -> PyResult<bool> {
            Ok(self.is_native()
                && crate::parse::callback_free(&self.nodes)
                && !TEMPLATE_RENDERED
                    .import(py, "django.test.signals", "template_rendered")?
                    .getattr(intern!(py, "receivers"))?
                    .is_truthy()?)
        }

        pub(crate) fn is_native(&self) -> bool {
            self.python_renderer.is_none()
        }

        pub(crate) fn extends_parent(&self) -> bool {
            self.nodes
                .iter()
                .any(|node| matches!(node.as_tag(), Some(Tag::Extends { .. })))
        }

        pub(crate) fn native_partials(&self) -> &HashMap<String, PartialDefinition> {
            self.caches.native_partials.get_or_init(|| {
                fn collect(nodes: &[TokenTree], partials: &mut HashMap<String, PartialDefinition>) {
                    for node in nodes {
                        if let Some(Tag::PartialDef { definition, .. }) = node.as_tag() {
                            partials.insert(definition.name.clone(), definition.clone());
                        }
                        for children in node.child_nodes() {
                            collect(children, partials);
                        }
                    }
                }
                let mut partials = HashMap::new();
                collect(&self.nodes, &mut partials);
                partials
            })
        }

        pub(crate) fn native_blocks(&self) -> &HashMap<String, Gc<Vec<TokenTree>>> {
            self.caches.native_blocks.get_or_init(|| {
                fn collect(nodes: &[TokenTree], blocks: &mut HashMap<String, Gc<Vec<TokenTree>>>) {
                    for node in nodes {
                        if let Some(Tag::Block { name, nodes }) = node.as_tag() {
                            blocks.insert(name.clone(), nodes.clone());
                        }
                        for children in node.child_nodes() {
                            collect(children, blocks);
                        }
                    }
                }
                let mut blocks = HashMap::new();
                collect(&self.nodes, &mut blocks);
                blocks
            })
        }

        pub(crate) fn block_template(&self, nodes: Gc<Vec<TokenTree>>) -> Self {
            // A detached body must resolve definitions from the complete owner,
            // including definitions outside an inherited block.
            self.native_partials();
            Self {
                has_inheritance: Self::nodes_have_inheritance(&nodes),
                has_python_callbacks: self.has_python_callbacks
                    && Self::nodes_have_callbacks(&nodes),
                interop_fragment: self.interop_fragment,
                api: self.api,
                owner_handle: OwnerHandle::default(),
                nodes,
                caches: TemplateCaches {
                    native_partials: self.caches.native_partials.clone(),
                    ..TemplateCaches::default()
                },
                ..self.clone()
            }
        }

        fn has_inheritance(&self) -> bool {
            self.has_inheritance
        }

        fn nodes_have_callbacks(nodes: &[TokenTree]) -> bool {
            nodes.iter().any(|node| {
                matches!(node.as_tag(), Some(Tag::PythonNode(_)))
                    || node
                        .child_nodes()
                        .iter()
                        .any(|children| Self::nodes_have_callbacks(children))
            })
        }

        fn nodes_have_inheritance(nodes: &[TokenTree]) -> bool {
            fn contains(nodes: &[TokenTree]) -> bool {
                nodes.iter().any(|node| {
                    matches!(node.as_tag(), Some(Tag::Block { .. } | Tag::Extends { .. }))
                        || node.child_nodes().iter().any(|nodes| contains(nodes))
                })
            }
            contains(nodes)
        }

        pub(crate) fn compiled_blocks<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
            self.caches
                .fallback_blocks
                .0
                .get_or_try_init(py, || {
                    fn collect(
                        py: Python<'_>,
                        owner: &Template,
                        nodes: &[TokenTree],
                        blocks: &Bound<'_, PyDict>,
                    ) -> PyResult<()> {
                        for node in nodes {
                            if let Some(Tag::Block { name, nodes }) = node.as_tag() {
                                let body = owner.block_template(nodes.clone());
                                let block = py
                                    .import("django_rusty_templates.inheritance")?
                                    .getattr("make_block")?
                                    .call1((name, Py::new(py, body)?))?;
                                blocks.set_item(name, block)?;
                            }
                            for children in node.child_nodes() {
                                collect(py, owner, children, blocks)?;
                            }
                        }
                        Ok(())
                    }
                    let blocks = PyDict::new(py);
                    collect(py, self, &self.nodes, &blocks)?;
                    Ok(blocks.into_any().unbind())
                })
                .map(|blocks| blocks.bind(py).clone())
        }

        pub(crate) fn render_chain(
            &self,
            py: Python<'_>,
            context: &mut Context,
        ) -> RenderResult<'_> {
            if let Some(renderer) = &self.python_renderer {
                renderer
                    .bind(py)
                    .call_method1("bind_origin", (self.origin(),))?;
                let output: String = renderer
                    .bind(py)
                    .call_method1("render", (context.django_context(py)?,))?
                    .extract()?;
                return Ok(Cow::Owned(output));
            }
            let mut output = String::with_capacity(self.template.len());
            self.render_chain_into(py, context, &mut output)?;
            Ok(Cow::Owned(output))
        }

        pub(crate) fn render_chain_into(
            &self,
            py: Python<'_>,
            context: &mut Context,
            output: &mut String,
        ) -> crate::render::RenderIntoResult {
            self.render_chain_with_owner_into(py, context, output, None)
        }

        fn render_chain_with_owner_into(
            &self,
            py: Python<'_>,
            context: &mut Context,
            output: &mut String,
            owner: Option<&Gc<Self>>,
        ) -> crate::render::RenderIntoResult {
            if let Some(renderer) = &self.python_renderer {
                renderer
                    .bind(py)
                    .call_method1("bind_origin", (self.origin(),))?;
                let rendered = renderer
                    .bind(py)
                    .call_method1("render", (context.django_context(py)?,))?;
                crate::render::types::append_python_string(&rendered, false, output)?;
                return Ok(());
            }
            // Django fallbacks already signal via Template._render. Native regions
            // inside those templates are implementation details, not templates.
            if context.instrument_render {
                let signal =
                    TEMPLATE_RENDERED.import(py, "django.test.signals", "template_rendered")?;
                // Signal.has_listeners() takes a lock and inspects receivers even
                // when its list is empty. Most production renders have none.
                if signal.getattr("receivers")?.is_truthy()?
                    && signal.call_method0("has_listeners")?.is_truthy()?
                {
                    let template = Py::new(py, self.clone())?;
                    let kwargs = PyDict::new(py);
                    kwargs.set_item("sender", &template)?;
                    kwargs.set_item("template", &template)?;
                    if context.formatting_context.is_none() {
                        crate::fallbacks::record("context", "signal_export");
                    }
                    kwargs.set_item("context", context.django_context(py)?)?;
                    signal.call_method("send", (), Some(&kwargs))?;
                }
            }
            if context.formatting_context.is_none() && self.has_python_callbacks {
                let direct_input =
                    context.current_template.is_none() && context.callback_input.is_some();
                let live = if direct_input {
                    context
                        .callback_input
                        .as_ref()
                        .expect("direct input requires a caller")
                        .bind(py)
                        .call0()?
                } else {
                    context.django_context(py)?
                };
                let processor_values = if direct_input
                    && live
                        .getattr("_processors_index")
                        .is_ok_and(|index| !index.is_none())
                {
                    Some(context.as_dict(py)?)
                } else {
                    None
                };
                let scope = py
                    .import("django_rusty_templates.compiler")?
                    .getattr("begin_render")?
                    .call1((&live, Py::new(py, self.clone())?, processor_values))?;
                let before: Option<HashMap<String, Py<PyAny>>> = if direct_input {
                    None
                } else {
                    Some(live.call_method0("flatten")?.extract()?)
                };
                // A Context made here is reachable from Python only through
                // what it hands to callbacks, which raises this count.
                if !direct_input {
                    context.live_refs = crate::render::live::outside_references(&live)?;
                }
                context.formatting_context = Some(live.unbind());
                let result =
                    self.render_body_with_owner_into(py, &self.nodes, context, output, owner);
                context.live_refs = None;
                let live = context
                    .formatting_context
                    .take()
                    .expect("callback context initialized");
                let cleanup = scope.call_method0("close");
                if result.is_ok() {
                    cleanup?;
                }
                if let Some(before) = before {
                    let after: HashMap<String, Py<PyAny>> =
                        live.bind(py).call_method0("flatten")?.extract()?;
                    for (name, value) in after {
                        if before
                            .get(&name)
                            .is_none_or(|previous| !previous.bind(py).is(value.bind(py)))
                        {
                            context.insert(name, value.into_bound(py))?;
                        }
                    }
                } else {
                    context.refresh_assignments(py, live.bind(py))?;
                }
                return result;
            }
            self.render_body_with_owner_into(py, &self.nodes, context, output, owner)
        }

        pub(crate) fn render_body<'a>(
            &'a self,
            py: Python<'_>,
            nodes: &[TokenTree],
            context: &mut Context,
        ) -> RenderResult<'a> {
            let mut output = String::with_capacity(self.template.len());
            self.render_body_into(py, nodes, context, &mut output)?;
            Ok(Cow::Owned(output))
        }

        pub(crate) fn render_body_into(
            &self,
            py: Python<'_>,
            nodes: &[TokenTree],
            context: &mut Context,
            output: &mut String,
        ) -> crate::render::RenderIntoResult {
            self.render_body_with_owner_into(py, nodes, context, output, None)
        }

        pub(crate) fn render_body_with_owner_into(
            &self,
            py: Python<'_>,
            nodes: &[TokenTree],
            context: &mut Context,
            output: &mut String,
            owner: Option<&Gc<Self>>,
        ) -> crate::render::RenderIntoResult {
            let python_blocks = if self.has_inheritance() && context.formatting_context.is_some() {
                Some(self.compiled_blocks(py)?.unbind())
            } else {
                None
            };
            let previous_python_blocks =
                std::mem::replace(&mut context.python_blocks, python_blocks);
            // Includes and blocks already own GC-visible template handles.
            // Reuse them instead of allocating and cloning complete templates.
            let owner = match owner {
                Some(owner) => owner.clone(),
                None => self.owner_handle(py).clone(),
            };
            if context.root_template.is_none() {
                context.root_template = Some(owner.clone());
            }
            let previous_template = context.current_template.replace(owner);
            let previous_invalid = std::mem::replace(
                &mut context.string_if_invalid,
                self.engine.string_if_invalid.clone(),
            );
            let result = (|| {
                let template = TemplateString(&self.template);
                let mut join = crate::render::JoinResults::default();
                let mut index = 0;
                let mut run_end = 0;
                while let Some(node) = nodes.get(index) {
                    // A sequence of output expressions has no assignments.
                    // Read formatting flags once if Python cannot reach the
                    // context. Short runs cost less than the reference check.
                    let mut result = None;
                    if context.formatting_context.is_some()
                        && index >= run_end
                        && nodes.len() - index >= 8
                        && !matches!(node, TokenTree::Tag(_))
                    {
                        run_end = index
                            + nodes[index..]
                                .iter()
                                .take_while(|n| !matches!(n, TokenTree::Tag(_)))
                                .count();
                        if run_end - index >= 8 {
                            result = context.shadowed(py, |context| {
                                for next in &nodes[index..run_end] {
                                    next.render_into(py, template, context, output)?;
                                }
                                index = run_end - 1;
                                Ok(())
                            })?;
                        }
                    }
                    match result.unwrap_or_else(|| node.render_into(py, template, context, output))
                    {
                        Err(PyRenderError::InvalidTagResult(value)) => join.push(index, value),
                        Err(PyRenderError::PyErr(error)) => {
                            if self.engine.debug.load(Ordering::Relaxed) && !self.interop_fragment {
                                let _ = (|| -> PyResult<()> {
                                    py.import("django_rusty_templates.diagnostics")?
                                        .getattr("attach_debug")?
                                        .call1((
                                            self.template.as_ref(),
                                            error.value(py),
                                            self.filename
                                                .as_ref()
                                                .map(|path| path.to_string_lossy().into_owned()),
                                            self.engine.allow_multiline_tags,
                                        ))?;
                                    Ok(())
                                })();
                            }
                            return Err(error.into());
                        }
                        Err(error) => return Err(self.render_error(error).into()),
                        Ok(()) => {}
                    }
                    index += 1;
                }
                join.finish(py)
            })();
            context.string_if_invalid = previous_invalid;
            context.python_blocks = previous_python_blocks;
            context.current_template = previous_template;
            result
        }

        fn render_django_context(
            &self,
            py: Python<'_>,
            context: Bound<'_, PyAny>,
            instrument_render: bool,
        ) -> PyResult<String> {
            let mut rendering_context = Context::new(
                HashMap::new(),
                context.getattr("request").ok().map(Bound::unbind),
                context.getattr("autoescape")?.extract()?,
            );
            rendering_context.use_l10n = context.getattr("use_l10n")?.extract()?;
            rendering_context.use_tz = context.getattr("use_tz")?.extract()?;
            rendering_context.format_values = true;
            rendering_context.formatting_context = Some(context.unbind());
            rendering_context.instrument_render = instrument_render;
            self._render(py, &mut rendering_context)
        }

        fn _render(&self, py: Python<'_>, context: &mut Context) -> PyResult<String> {
            self.render_chain(py, context)
                .map(Cow::into_owned)
                .map_err(|error| self.render_error(error))
        }

        pub(crate) fn render_error(&self, error: PyRenderError) -> PyErr {
            let error = match error.try_into_render_error() {
                Ok(error) => error,
                Err(error) => return error,
            };
            let span = miette::Diagnostic::labels(&error)
                .and_then(|mut labels| labels.next())
                .map(|label| (label.offset(), label.len()));
            let error = match error {
                RenderError::RelativePathError(_) => {
                    let canonical_message = self.engine.django_series >= (6, 0)
                        && matches!(
                            &error,
                            RenderError::RelativePathError(
                                crate::path::RelativePathError::Outside { .. }
                            )
                        );
                    let message = error.to_string();
                    let diagnostic = TemplateSyntaxError::with_source_code(
                        error.into(),
                        self.template.to_string(),
                    );
                    if canonical_message {
                        let canonical = TemplateSyntaxError::new_err(message);
                        Python::attach(|py| {
                            let _ = canonical
                                .value(py)
                                .setattr("rusty_diagnostic", diagnostic.value(py).to_string());
                        });
                        canonical
                    } else {
                        diagnostic
                    }
                }
                RenderError::VariableDoesNotExist { .. }
                | RenderError::ArgumentDoesNotExist { .. } => {
                    VariableDoesNotExist::with_source_code(error.into(), self.template.to_string())
                }
                RenderError::InvalidArgumentInteger { .. }
                | RenderError::InvalidArgumentString { .. }
                | RenderError::TupleUnpackError { .. } => {
                    PyValueError::with_source_code(error.into(), self.template.to_string())
                }
                RenderError::OverflowError { .. } | RenderError::InvalidArgumentFloat { .. } => {
                    PyOverflowError::with_source_code(error.into(), self.template.to_string())
                }
            };
            if self.engine.debug.load(Ordering::Relaxed)
                && let Some(span) = span
            {
                Python::attach(|py| {
                    let _ = (|| -> PyResult<()> {
                        error.value(py).setattr("_rusty_token_span", span)?;
                        if self.interop_fragment {
                            return Ok(());
                        }
                        py.import("django_rusty_templates.diagnostics")?
                            .getattr("attach_debug")?
                            .call1((
                                self.template.as_ref(),
                                error.value(py),
                                self.filename
                                    .as_ref()
                                    .map(|path| path.to_string_lossy().into_owned()),
                                self.engine.allow_multiline_tags,
                            ))?;
                        Ok(())
                    })();
                });
            }
            error
        }
    }

    #[pymethods]
    impl Template {
        /// Compiled engines and templates don't change, so a copy shares
        /// the original, as code that copies Django's objects expects.
        fn __copy__(slf: Py<Self>) -> Py<Self> {
            slf
        }

        fn __deepcopy__(slf: Py<Self>, _memo: &Bound<'_, PyAny>) -> Py<Self> {
            slf
        }

        fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
            self.trace(&visit)
        }

        /// This template as the `RustyTemplates` backend hands it out.
        fn _for_backend(&self) -> Self {
            Self {
                api: Api::Backend,
                ..self.clone()
            }
        }

        /// The engine-level template inside a backend template, as on
        /// Django's backend `Template`. `{% include %}` unwraps one with it,
        /// and it takes a `Context`.
        #[getter]
        fn template(&self) -> PyResult<Self> {
            if self.api == Api::Engine {
                return Err(PyAttributeError::new_err(
                    "'Template' object has no attribute 'template'",
                ));
            }
            Ok(Self {
                api: Api::Engine,
                ..self.clone()
            })
        }

        #[getter]
        fn _is_native(&self) -> bool {
            self.python_renderer.is_none()
        }

        #[getter]
        fn _has_extends(&self) -> bool {
            self.nodes
                .iter()
                .any(|node| matches!(node.as_tag(), Some(Tag::Extends { .. })))
        }

        #[getter]
        fn _inheritance_blocks<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
            self.compiled_blocks(py)
        }

        #[getter]
        fn _django_template<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
            if let Some(renderer) = &self.python_renderer {
                renderer
                    .bind(py)
                    .call_method1("bind_origin", (self.origin(),))?;
                return Ok(renderer.bind(py).clone());
            }
            let renderer =
                self.caches
                    .django_renderer
                    .0
                    .get_or_try_init(py, || -> PyResult<Py<PyAny>> {
                        Ok(py
                            .import("django_rusty_templates.interop")?
                            .getattr("compile_template")?
                            .call1((
                                self.template.as_ref(),
                                PyEngine {
                                    engine: self.engine.clone(),
                                },
                                self.filename
                                    .as_ref()
                                    .map(|path| path.to_string_lossy().into_owned()),
                                self.template_name.as_deref(),
                            ))?
                            .unbind())
                    })?;
            renderer
                .bind(py)
                .call_method1("bind_origin", (self.origin(),))?;
            Ok(renderer.bind(py).clone())
        }

        #[pyo3(name = "_render")]
        fn render_inheritance(
            &self,
            py: Python<'_>,
            context: Bound<'_, PyAny>,
        ) -> PyResult<String> {
            if let Some(renderer) = &self.python_renderer {
                renderer
                    .bind(py)
                    .call_method1("bind_origin", (self.origin(),))?;
                renderer
                    .bind(py)
                    .call_method1("_render", (context,))?
                    .extract()
            } else {
                if self.has_inheritance() {
                    if !context
                        .getattr("render_context")?
                        .call_method1("get", ("block_context",))?
                        .is_none()
                    {
                        // Render the compiled native body against Django's
                        // block stack without recompiling the ancestor.
                        return self.render_django_context(py, context, true);
                    }
                    return self.py_render(py, Some(context), None);
                }
                self.render_django_context(py, context, true)
            }
        }

        fn get_exception_info<'py>(
            &self,
            py: Python<'py>,
            exception: Bound<'py, PyAny>,
            token: Bound<'py, PyAny>,
        ) -> PyResult<Bound<'py, PyAny>> {
            py.import("django_rusty_templates.diagnostics")?
                .getattr("get_exception_info")?
                .call1((self.template.as_ref(), self.origin(), exception, token))
        }

        #[getter]
        fn extra_data<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
            match &self.python_renderer {
                Some(renderer) => renderer.bind(py).getattr("extra_data"),
                None => self
                    .caches
                    .partial_data
                    .0
                    .get_or_try_init(py, || {
                        let data = PyDict::new(py);
                        if !self.native_partials().is_empty() {
                            let partials = PyDict::new(py);
                            let mut definitions: Vec<_> = self.native_partials().values().collect();
                            definitions
                                .sort_by_key(|definition| definition.span.0 + definition.span.1);
                            for definition in definitions {
                                let name = &definition.name;
                                let body = self.block_template(definition.nodes.clone());
                                let debug = self.engine.debug.load(Ordering::Relaxed);
                                let start = debug
                                    .then(|| self.template[..definition.span.0].chars().count());
                                let end = debug.then(|| {
                                    self.template[..definition.span.0 + definition.span.1]
                                        .chars()
                                        .count()
                                });
                                let partial = py
                                    .import("django_rusty_templates.inheritance")?
                                    .getattr("make_partial")?
                                    .call1((name, Py::new(py, body)?, self.origin(), start, end))?;
                                partials.set_item(name, partial)?;
                            }
                            data.set_item("partials", partials)?;
                        }
                        Ok(data.into_any().unbind())
                    })
                    .map(|data| data.bind(py).clone()),
            }
        }

        #[getter]
        fn name(&self) -> Option<&str> {
            self.template_name.as_deref()
        }

        #[getter]
        fn source(&self) -> &str {
            &self.template
        }

        #[getter]
        pub(crate) fn origin(&self) -> Origin {
            Origin {
                name: self.filename.as_ref().map_or_else(
                    || "<unknown source>".to_string(),
                    |filename| filename.to_string_lossy().to_string(),
                ),
                template_name: self.template_name.clone(),
                custom_source: self.custom_source.clone(),
                loader: if self.loader_path.is_empty() {
                    None
                } else {
                    Some(LoaderView {
                        engine: self.engine.clone(),
                        path: self.loader_path.clone(),
                    })
                },
            }
        }

        #[getter]
        fn engine(&self) -> PyEngine {
            PyEngine {
                engine: self.engine.clone(),
            }
        }

        #[getter]
        fn nodelist<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
            if let Some(renderer) = &self.python_renderer {
                return renderer.bind(py).getattr("nodelist");
            }
            // This Python tree is for Django tooling and inspection only;
            // rendering always uses the compiled Rust nodes above.
            self.caches
                .inspection_nodes
                .0
                .get_or_try_init(py, || {
                    let libraries = PyDict::new(py);
                    for (name, library) in &self.engine.libraries {
                        libraries.set_item(name, library)?;
                    }
                    let builtins = PyList::empty(py);
                    for library in &self.engine.template_builtins {
                        builtins.append(library.bind(py))?;
                    }
                    Ok(py
                        .import("django_rusty_templates.inspection")?
                        .getattr("build_nodelist")?
                        .call1((
                            self.template.as_ref(),
                            libraries,
                            builtins,
                            self.origin(),
                            self.engine.debug.load(Ordering::Relaxed),
                            self.engine.allow_multiline_tags,
                        ))?
                        .unbind())
                })
                .map(|nodes| nodes.bind(py).clone())
        }

        fn __hash__(&self) -> u64 {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            self.template.hash(&mut hasher);
            self.filename.hash(&mut hasher);
            Gc::as_ptr(&self.engine).hash(&mut hasher);
            hasher.finish()
        }

        fn __eq__(&self, other: &Bound<'_, PyAny>) -> bool {
            other.extract::<PyRef<'_, Self>>().is_ok_and(|other| {
                self.template == other.template
                    && self.filename == other.filename
                    && Gc::ptr_eq(&self.engine, &other.engine)
            })
        }

        /// Render a variable fragment inside an already-bound Django template.
        /// Read only referenced roots, keeping formatting on the live context.
        fn _render_fragment(&self, py: Python<'_>, context: Bound<'_, PyAny>) -> PyResult<String> {
            self.render_django_context(py, context, false)
        }

        #[pyo3(name = "render", signature = (context=None, request=None))]
        fn render_safe<'py>(
            &self,
            py: Python<'py>,
            context: Option<Bound<'py, PyAny>>,
            request: Option<Bound<'py, PyAny>>,
        ) -> PyResult<Bound<'py, PyAny>> {
            let rendered = self.py_render(py, context, request)?;
            // `mark_safe` of a plain `str` is `SafeString(str)`. Building it
            // directly skips a Python-level call on every render.
            SAFE_STRING
                .import(py, "django.utils.safestring", "SafeString")?
                .call1((rendered,))
        }
    }

    enum ContextInput<'py> {
        /// Django stores the caller's dictionary directly in Context(dict).
        Plain(Bound<'py, PyDict>),
        /// A small stack that may be eligible for native string bindings.
        Layers(Bound<'py, PyList>),
        Other,
    }

    fn context_input<'py>(
        py: Python<'py>,
        context: &Bound<'py, PyAny>,
        context_class: &Bound<'py, PyAny>,
    ) -> PyResult<ContextInput<'py>> {
        if !context.get_type().is(context_class) {
            return Ok(ContextInput::Other);
        }
        let Ok(dicts) = context
            .getattr(intern!(py, "dicts"))?
            .cast_into_exact::<PyList>()
        else {
            return Ok(ContextInput::Other);
        };
        if dicts.len() != 2 {
            // The caller's data is usually the largest layer. Reject it
            // before inspecting the template or walking the stack.
            if dicts.len() > 2
                && let Ok(data) = dicts.get_item(1)?.cast_into::<PyDict>()
                && data.len() <= crate::render::live::MAX_BINDINGS
            {
                return Ok(ContextInput::Layers(dicts));
            }
            return Ok(ContextInput::Other);
        }
        let (Ok(builtins), Ok(dict)) = (
            dicts.get_item(0)?.cast_into_exact::<PyDict>(),
            dicts.get_item(1)?.cast_into_exact::<PyDict>(),
        ) else {
            return Ok(ContextInput::Other);
        };
        let is_builtin = |name: &Bound<'py, PyString>, expected: &Bound<'py, PyAny>| {
            builtins
                .get_item(name)
                .map(|value| value.is_some_and(|value| value.is(expected)))
        };
        let standard = builtins.len() == 3
            && is_builtin(intern!(py, "True"), PyBool::new(py, true).as_any())?
            && is_builtin(intern!(py, "False"), PyBool::new(py, false).as_any())?
            && is_builtin(intern!(py, "None"), &py.None().into_bound(py))?;
        Ok(if standard {
            ContextInput::Plain(dict)
        } else {
            ContextInput::Other
        })
    }

    impl Template {
        #[expect(
            clippy::too_many_lines,
            reason = "selects a context binding strategy before the native render; split candidate"
        )]
        pub fn py_render(
            &self,
            py: Python<'_>,
            context: Option<Bound<'_, PyAny>>,
            request: Option<Bound<'_, PyAny>>,
        ) -> PyResult<String> {
            if self.api == Api::Backend
                && let Some(context) = &context
                && !context.is_none()
                && !context.is_instance_of::<PyDict>()
            {
                // As `django.template.context.make_context` reports it.
                return Err(PyTypeError::new_err(format!(
                    "context must be a dict rather than {}.",
                    context.get_type().name()?
                )));
            }
            if let Some(renderer) = &self.python_renderer {
                renderer
                    .bind(py)
                    .call_method1("bind_origin", (self.origin(),))?;
                return renderer
                    .bind(py)
                    .call_method1("render", (context, request))?
                    .extract();
            }
            let mut base_context = Vec::from([
                ("None".to_string(), py.None()),
                ("True".to_string(), PyBool::new(py, true).to_owned().into()),
                (
                    "False".to_string(),
                    PyBool::new(py, false).to_owned().into(),
                ),
            ]);
            if let Some(ref py_context) = context
                && py_context.is_instance_of::<PyContext>()
            {
                let extracted: PyContext = py_context.extract()?;
                let mut context = extracted
                    .context
                    .lock_py_attached(py)
                    .expect("Mutex should not be poisoned");
                // A tag rendering another template with its context starts a
                // new render: Django pushes a fresh render context, so the
                // caller's block table and extends history stay out of it.
                return self
                    .with_render_scope(py, &mut context, |context| {
                        self.render_chain(py, context).map(Cow::into_owned)
                    })
                    .map_err(|error| self.render_error(error));
            }
            let context_class = DJANGO_CONTEXT.import(py, "django.template.context", "Context")?;
            let is_django_context = context
                .as_ref()
                .map(|context| context.is_instance(context_class))
                .transpose()?
                .unwrap_or(false);
            let request = match request {
                Some(request) => Some(request),
                // `getattr_opt` skips building an `AttributeError` for the
                // usual plain `Context`, which has neither attribute.
                None if is_django_context => context
                    .as_ref()
                    .and_then(|context| context.getattr_opt(intern!(py, "request")).ok().flatten()),
                None => None,
            };
            let processor_index = if is_django_context {
                context
                    .as_ref()
                    .and_then(|context| {
                        context
                            .getattr_opt(intern!(py, "_processors_index"))
                            .ok()
                            .flatten()
                    })
                    .map(|index| index.extract::<usize>())
                    .transpose()?
            } else {
                None
            };
            let already_bound = is_django_context
                && context.as_ref().is_some_and(|context| {
                    context
                        .getattr("template")
                        .is_ok_and(|template| !template.is_none())
                });
            let input_kind = match &context {
                Some(input) if is_django_context => context_input(py, input, context_class)?,
                _ => ContextInput::Other,
            };
            if is_django_context
                && processor_index.is_none()
                && request.is_none()
                && let Some(input) = &context
                // Subclasses overriding flatten() rely on the snapshot bridge.
                && (self.has_python_callbacks
                    || (!already_bound
                        && !matches!(input_kind, ContextInput::Plain(_))
                        && (input.get_type().is(context_class)
                            || input.get_type().getattr(intern!(py, "flatten"))?
                                .is(&context_class.getattr(intern!(py, "flatten"))?))))
            {
                // Only snapshot when the entire render is known to run
                // without callbacks. Signals can mutate the original stack.
                if !self.has_python_callbacks
                    && let ContextInput::Layers(dicts) = &input_kind
                    && let Some(inputs) = self.caches.string_inputs.get_or_init(|| {
                        crate::render::live::StringInputs::collect(&self.nodes, &self.template)
                    })
                    && !TEMPLATE_RENDERED
                        .import(py, "django.test.signals", "template_rendered")?
                        .getattr(intern!(py, "receivers"))?
                        .is_truthy()?
                    && let Some(bindings) = inputs.bind(dicts)?
                {
                    input.setattr("template_name", self.template_name.as_deref())?;
                    let mut native =
                        Context::new(bindings, None, input.getattr("autoescape")?.extract()?);
                    native.format_values = true;
                    return self._render(py, &mut native);
                }
                drop(input_kind);
                let scope = py
                    .import("django_rusty_templates.compiler")?
                    .getattr("begin_render")?
                    .call1((input, Py::new(py, self.clone())?))?;
                let result = self.render_django_context(py, input.clone(), true);
                let cleanup = scope.call_method0("close");
                if result.is_ok() {
                    cleanup?;
                }
                return result;
            }
            // Django-owned include loops already have a live, bound context.
            // Text and variable templates need no native assignment scopes, so
            // resolve their referenced roots directly rather than flattening
            // and importing every caller variable for each included child.
            if already_bound
                && self
                    .nodes
                    .iter()
                    .all(|node| !matches!(node, TokenTree::Tag(_)))
            {
                return self.render_django_context(
                    py,
                    context.expect("already_bound requires a Django context"),
                    true,
                );
            }
            let mut processor_values = HashMap::new();
            if let Some(ref request) = request
                && !already_bound
                && (!is_django_context || processor_index.is_some())
            {
                let mut processors: Vec<_> = self
                    .engine
                    .loaded_context_processors
                    .iter()
                    .map(|processor| processor.bind(py).clone())
                    .collect();
                if is_django_context
                    && let Some(ref context) = context
                    && let Ok(extra) = context.getattr("_processors")
                {
                    processors.extend(extra.try_iter()?.collect::<PyResult<Vec<_>>>()?);
                }
                for processor in processors {
                    let result = processor.call1((request,))?;
                    let values: HashMap<String, Py<PyAny>> =
                        result.extract().map_err(|error: PyErr| {
                            let name = processor
                                .getattr("__qualname__")
                                .map_or_else(|_| "unknown".to_string(), |name| name.to_string());
                            let name = if is_django_context {
                                name
                            } else {
                                let module = processor.getattr("__module__").map_or_else(
                                    |_| "unknown".to_string(),
                                    |module| module.to_string(),
                                );
                                format!("{module}.{name}")
                            };
                            let message = if is_django_context {
                                format!("Context processor {name} didn't return a dictionary.")
                            } else {
                                format!("Context processor '{name}' didn't return a dictionary.")
                            };
                            let not_a_dict = PyTypeError::new_err(message);
                            not_a_dict.set_cause(py, Some(error));
                            not_a_dict
                        })?;
                    processor_values.extend(values);
                }
            }
            let mut autoescape = self.engine.autoescape;
            let mut source = None;
            let mut use_l10n = None;
            let mut use_tz = None;
            if let Some(ref context) = context {
                if is_django_context {
                    autoescape = context.getattr("autoescape")?.extract()?;
                    use_l10n = context.getattr("use_l10n")?.extract()?;
                    use_tz = context.getattr("use_tz")?.extract()?;
                    if let Some(index) = processor_index.filter(|_| !already_bound) {
                        for (position, dict) in context.getattr("dicts")?.try_iter()?.enumerate() {
                            if position == index {
                                base_context.extend(processor_values.drain());
                            } else {
                                base_context.extend(dict?.extract::<HashMap<String, Py<PyAny>>>()?);
                            }
                        }
                    } else if let ContextInput::Plain(dict) = input_kind {
                        // Read the caller's dict lazily, as for a dict input.
                        source = Some(dict);
                    } else {
                        crate::fallbacks::record("context", "flatten");
                        base_context.extend(context.call_method0("flatten")?.extract::<HashMap<
                            String,
                            Py<PyAny>,
                        >>(
                        )?);
                    }
                } else {
                    base_context.extend(processor_values);
                    // A dict is read lazily, so names the template never uses
                    // cost nothing. Like Django, other key types are ignored.
                    // Django reads the caller's dict live as well, so no copy
                    // is taken: one would cost time in proportion to its size.
                    if let Ok(dict) = context.cast::<PyDict>() {
                        source = Some(dict.clone());
                    } else {
                        base_context.extend(context.extract::<HashMap<String, Py<PyAny>>>()?);
                    }
                }
            } else {
                base_context.extend(processor_values);
            }
            let mut rendering_context =
                Context::new(base_context, request.map(pyo3::Bound::unbind), autoescape);
            if let Some(source) = &source {
                rendering_context = rendering_context.with_source(source);
            }
            rendering_context.use_l10n = use_l10n;
            rendering_context.use_tz = use_tz;
            rendering_context.format_values = true;
            if is_django_context && let Some(input) = &context {
                if !already_bound {
                    input.setattr("template_name", self.template_name.as_deref())?;
                }
                rendering_context.callback_input = Some(Gc::new(
                    WEAKREF
                        .import(py, "weakref", "ref")?
                        .call1((input,))?
                        .unbind(),
                ));
            }
            let result = self._render(py, &mut rendering_context);
            if is_django_context && let Some(input) = &context {
                input.setattr("autoescape", rendering_context.autoescape)?;
                input.setattr("use_l10n", rendering_context.use_l10n)?;
                input.setattr("use_tz", rendering_context.use_tz)?;
            }
            if let Some(context) = context {
                rendering_context.write_assignments(py, &context)?;
            }
            result
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::gc::Gc;
    use pyo3::types::PyAnyMethods;

    use super::django_rusty_templates::*;

    use pyo3::Python;
    use pyo3::types::{PyDict, PyDictMethods, PyList, PyString};

    #[test]
    fn test_syntax_error() {
        Python::initialize();

        Python::attach(|py| {
            let mut filename = std::env::current_dir().unwrap();
            filename.push("tests");
            filename.push("templates");
            filename.push("parse_error.txt");

            let expected = format!(
                "TemplateSyntaxError:   × Empty variable tag
   ╭─[{}:1:28]
 1 │ This is an empty variable: {{{{ }}}}
   ·                            ──┬──
   ·                              ╰── here
   ╰────
",
                filename.display(),
            );

            let engine = Gc::new(Engine::empty());
            let template_string = std::fs::read_to_string(&filename).unwrap();
            let error = temp_env::with_var("NO_COLOR", Some("1"), || {
                Template::new(
                    py,
                    &template_string,
                    filename,
                    "parse_error.txt",
                    engine,
                    (&[], &[]),
                )
                .unwrap_err()
            });

            let error_string = format!(
                "TemplateSyntaxError: {}",
                error.value(py).getattr("rusty_diagnostic").unwrap()
            );
            assert_eq!(error_string, expected);
        });
    }

    #[test]
    fn test_syntax_error_from_string() {
        Python::initialize();

        Python::attach(|py| {
            let engine = Gc::new(Engine::empty());
            let template_string = "{{ foo.bar|title'foo' }}".to_string();
            let error = temp_env::with_var("NO_COLOR", Some("1"), || {
                Template::new_from_string(py, template_string, engine).unwrap_err()
            });

            let expected = "TemplateSyntaxError:   × Could not parse the remainder
   ╭────
 1 │ {{ foo.bar|title'foo' }}
   ·                 ──┬──
   ·                   ╰── here
   ╰────
";

            let error_string = format!(
                "TemplateSyntaxError: {}",
                error.value(py).getattr("rusty_diagnostic").unwrap()
            );
            assert_eq!(error_string, expected);
        });
    }

    #[test]
    fn test_render_empty_template() {
        Python::initialize();

        Python::attach(|py| {
            let engine = Gc::new(Engine::empty());
            let template_string = String::new();
            let template = Template::new_from_string(py, template_string, engine).unwrap();
            let context = PyDict::new(py).into_any();

            assert_eq!(template.py_render(py, Some(context), None).unwrap(), "");
        });
    }

    #[test]
    fn test_render_template_variable() {
        Python::initialize();

        Python::attach(|py| {
            let engine = Gc::new(Engine::empty());
            let template_string = "Hello {{ user }}!".to_string();
            let template = Template::new_from_string(py, template_string, engine).unwrap();
            let context = PyDict::new(py);
            context.set_item("user", "Lily").unwrap();

            assert_eq!(
                template
                    .py_render(py, Some(context.into_any()), None)
                    .unwrap(),
                "Hello Lily!"
            );
        });
    }

    #[test]
    fn test_render_template_unknown_variable() {
        Python::initialize();

        Python::attach(|py| {
            let engine = Gc::new(Engine::empty());
            let template_string = "Hello {{ user }}!".to_string();
            let template = Template::new_from_string(py, template_string, engine).unwrap();
            let context = PyDict::new(py).into_any();

            assert_eq!(
                template.py_render(py, Some(context), None).unwrap(),
                "Hello !"
            );
        });
    }

    #[test]
    fn test_render_template_variable_nested() {
        Python::initialize();

        Python::attach(|py| {
            let engine = Gc::new(Engine::empty());
            let template_string = "Hello {{ user.profile.names.0 }}!".to_string();
            let template = Template::new_from_string(py, template_string, engine).unwrap();
            let locals = PyDict::new(py);
            py.run(
                cr#"
class User:
    def __init__(self, names):
        self.profile = {"names": names}

user = User(["Lily"])
"#,
                None,
                Some(&locals),
            )
            .unwrap();
            let user = locals.get_item("user").unwrap().unwrap();
            let context = PyDict::new(py);
            context.set_item("user", user.into_any()).unwrap();

            assert_eq!(
                template
                    .py_render(py, Some(context.into_any()), None)
                    .unwrap(),
                "Hello Lily!"
            );
        });
    }

    #[test]
    fn test_engine_from_string() {
        Python::initialize();

        Python::attach(|py| {
            let engine = PyEngine::new(
                py,
                None,
                false,
                None,
                false,
                None,
                String::new(),
                "utf-8".to_string(),
                None,
                None,
                false,
                None,
                None,
            )
            .unwrap();
            let template_string = PyString::new(py, "Hello {{ user }}!");
            let template = engine.from_string(template_string).unwrap();
            let context = PyDict::new(py).into_any();

            assert_eq!(
                template.py_render(py, Some(context), None).unwrap(),
                "Hello !"
            );
        });
    }

    #[test]
    fn test_clone_template() {
        use std::collections::HashMap;

        use pyo3::IntoPyObject;
        use pyo3::types::{PyAnyMethods, PyListMethods};

        Python::initialize();

        Python::attach(|py| {
            let cwd = std::env::current_dir().unwrap();
            let sys_path = py.import("sys").unwrap().getattr("path").unwrap();
            let sys_path = sys_path.cast().unwrap();
            sys_path.append(cwd.to_string_lossy()).unwrap();
            let engine = PyEngine::new(
                py,
                Some(vec!["tests/templates"].into_pyobject(py).unwrap()),
                false,
                None,
                false,
                None,
                String::new(),
                "utf-8".to_string(),
                Some(
                    HashMap::from([("custom_filters", "tests.templatetags.custom_filters")])
                        .into_pyobject(py)
                        .unwrap()
                        .into_any(),
                ),
                None,
                false,
                None,
                None,
            )
            .unwrap();
            let template = engine
                .get_template_native(py, Some(PyString::new(py, "full_example.html").into_any()))
                .unwrap();
            let cloned = template.clone();
            assert_eq!(cloned.filename, template.filename);
            assert_eq!(cloned.template, template.template);
            assert_eq!(cloned.nodes, template.nodes);
            assert_eq!(cloned.engine.autoescape, template.engine.autoescape);
        });
    }

    #[test]
    fn test_engine_attributes() {
        use std::collections::HashMap;

        use pyo3::IntoPyObject;
        use pyo3::types::{PyAnyMethods, PyListMethods};

        Python::initialize();

        Python::attach(|py| {
            let cwd = std::env::current_dir().unwrap();
            let sys_path = py.import("sys").unwrap().getattr("path").unwrap();
            let sys_path = sys_path.cast().unwrap();
            sys_path.append(cwd.to_string_lossy()).unwrap();

            let engine = PyEngine::new(
                py,
                Some(
                    vec!["tests/templates", "other/templates"]
                        .into_pyobject(py)
                        .unwrap(),
                ),
                true,
                Some(
                    vec!["django.template.context_processors.debug"]
                        .into_pyobject(py)
                        .unwrap(),
                ),
                true,
                None,
                "INVALID".to_string(),
                "utf-8".to_string(),
                Some(
                    HashMap::from([("custom_filters", "tests.templatetags.custom_filters")])
                        .into_pyobject(py)
                        .unwrap()
                        .into_any(),
                ),
                None,
                false,
                None,
                None,
            )
            .unwrap();

            let py_engine = engine.into_pyobject(py).unwrap();
            py_engine.getattr("dirs").unwrap();
            py_engine.getattr("app_dirs").unwrap();
            py_engine.getattr("context_processors").unwrap();
            py_engine.getattr("debug").unwrap();
            py_engine.getattr("string_if_invalid").unwrap();
            py_engine.getattr("file_charset").unwrap();
            py_engine.getattr("builtins").unwrap();
            py_engine.getattr("libraries").unwrap();
            py_engine.getattr("autoescape").unwrap();

            // Non-trivial getters
            let dirs: Vec<String> = py_engine.getattr("dirs").unwrap().extract().unwrap();
            assert_eq!(dirs.len(), 2);
            assert!(dirs[0].ends_with("tests/templates"));
            assert!(dirs[1].ends_with("other/templates"));

            let file_charset: String = py_engine
                .getattr("file_charset")
                .unwrap()
                .extract()
                .unwrap();
            assert_eq!(file_charset, "utf-8");

            // TODO: support this once #89 lands
            // let loaders: Vec<String> = py_engine.getattr("loaders").unwrap().extract().unwrap();
            // assert_eq!(loaders.len(), 1);
            // assert_eq!(loaders[0], "django.template.loaders.cached.Loader");
        });
    }

    #[test]
    fn test_engine_app_dirs_with_loaders() {
        Python::initialize();

        Python::attach(|py| {
            let loaders = PyList::empty(py).into_any();
            let app_dirs = true;
            let engine_error = PyEngine::new(
                py,
                None,
                app_dirs,
                None,
                false,
                Some(loaders),
                String::new(),
                "utf-8".to_string(),
                None,
                None,
                false,
                None,
                None,
            )
            .unwrap_err();

            assert!(engine_error.is_instance_of::<ImproperlyConfigured>(py));
            let message = "app_dirs must not be set when loaders is defined.";
            assert_eq!(engine_error.value(py).to_string(), message);
        });
    }
}
