"""Django loader interfaces backed by the native loader state."""

from functools import cached_property, wraps

from django.template import Origin
from django.template.loaders.base import Loader as BaseLoader
from django.template.loaders.cached import Loader as CachedLoader


class LoaderOrigin(Origin):
    def __init__(self, native, loader):
        super().__init__(native.name, native.template_name, loader)
        self._native_origin = native

    def __eq__(self, other):
        return self._native_origin == getattr(other, "_native_origin", other)

    @property
    def loader_name(self):
        return self._native_origin.loader_name


def _customizing(name):
    method = getattr(list, name)

    @wraps(method)
    def change(self, *args, **kwargs):
        self._customized()
        return method(self, *args, **kwargs)

    return change


class LoaderList(list):
    """A list of loaders that tells the engine when it is changed."""

    def __init__(self, loaders, customized):
        super().__init__(loaders)
        self._customized = customized

    for _name in (
        "__delitem__ __iadd__ __imul__ __setitem__ append clear extend insert pop "
        "remove reverse sort"
    ).split():
        locals()[_name] = _customizing(_name)
    del _name


class Loader(BaseLoader):
    def __init__(self, native):
        self.__dict__["_native"] = native

    def __setattr__(self, name, value):
        # The native lookup wouldn't see a patched loader.
        self._native._customized()
        super().__setattr__(name, value)

    def __getattr__(self, name):
        return getattr(self._native, name)

    def __eq__(self, other):
        return self._native == getattr(other, "_native", other)

    @cached_property
    def loaders(self):
        return wrap_loaders(self._native.loaders)

    def get_dirs(self):
        if self._native.is_cached and self._native.has_external:
            return [
                directory for loader in self.loaders for directory in loader.get_dirs()
            ]
        return self._native.get_dirs()

    def get_template(self, template_name, skip=None):
        if skip or self._native.has_external:
            from .interop import find_template

            return find_template(self.engine, template_name, skip, loaders=[self])[0]
        return self._native.get_template(template_name)

    def get_template_sources(self, template_name):
        if self._native.is_cached:
            for loader in self.loaders:
                yield from loader.get_template_sources(template_name)
        else:
            for origin in self._native.get_template_sources(template_name):
                yield LoaderOrigin(origin, self)

    def get_contents(self, origin):
        return self._native.get_contents(getattr(origin, "_native_origin", origin))

    def _template_cache(self):
        """The cache to read. Unlike `get_template_cache`, not for changing."""
        replaced = self.__dict__.get("get_template_cache")
        return self._native._template_cache() if replaced is None else replaced

    def reset(self):
        # Django's cached loader clears `self.get_template_cache`. Give it a
        # loader that already has the cache, so this isn't seen as a change.
        view = object.__new__(type(self))
        view.__dict__.update(self.__dict__, get_template_cache=self._template_cache())
        super(Loader, view).reset()
        self._native.reset()


LoaderView = Loader


class CachedLoaderView(Loader, CachedLoader):
    pass


class ExternalLoaderView(Loader):
    """Preserve a custom loader's original source object for get_contents()."""

    def get_template_sources(self, template_name):
        for source in self._native.external.get_template_sources(template_name):
            origin = LoaderOrigin(
                self._native._origin(str(source.name), template_name, source), self
            )
            yield origin

    def get_dirs(self):
        get_dirs = getattr(self._native.external, "get_dirs", None)
        return () if get_dirs is None else get_dirs()

    def reset(self):
        self._native.external.reset()


def wrap_loader(native):
    if native.is_cached:
        return CachedLoaderView(native)
    if native.has_external:
        return ExternalLoaderView(native)
    return Loader(native)


def wrap_loaders(natives):
    loaders = [wrap_loader(native) for native in natives]
    customized = natives[0]._customized if natives else lambda: None
    return LoaderList(loaders, customized)
