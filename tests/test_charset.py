import pytest
from django.template import Context, Engine as DjangoEngine

from django_rusty_templates import Engine

pytestmark = pytest.mark.parametrize(
    "engine_class", [Engine, DjangoEngine], ids=["rusty", "django"]
)


def test_unknown_charset_is_lazy(engine_class, tmp_path):
    engine = engine_class(dirs=[tmp_path], file_charset="abc")
    assert engine.file_charset == "abc"
    assert engine.from_string("Hello").render(Context()) == "Hello"
    (tmp_path / "test.html").write_text("Hello")
    with pytest.raises(LookupError):
        engine.get_template("test.html")


def test_python_codec(engine_class, tmp_path):
    text = "Hello £"
    (tmp_path / "test.html").write_bytes(text.encode("utf-7"))
    engine = engine_class(dirs=[tmp_path], file_charset="utf-7")
    assert engine.get_template("test.html").render(Context()) == text


@pytest.mark.parametrize(
    ("charset", "data", "expected"),
    [
        ("utf-8", b"\xef\xbb\xbfHello", "\ufeffHello"),
        ("utf-8-sig", b"\xef\xbb\xbfHello", "Hello"),
        ("iso-8859-1", b"\x80\r\nHello", "\x80\nHello"),
        ("cp1252", b"\x80\rHello", "€\nHello"),
    ],
)
def test_file_decoding(engine_class, tmp_path, charset, data, expected):
    (tmp_path / "test.html").write_bytes(data)
    engine = engine_class(dirs=[tmp_path], file_charset=charset)
    assert engine.get_template("test.html").render(Context()) == expected


@pytest.mark.parametrize("charset", ["ascii", "utf-8"])
def test_invalid_bytes(engine_class, tmp_path, charset):
    (tmp_path / "test.html").write_bytes(b"Hello\xff")
    engine = engine_class(dirs=[tmp_path], file_charset=charset)
    with pytest.raises(UnicodeDecodeError) as exc:
        engine.get_template("test.html")
    assert exc.value.start == 5
