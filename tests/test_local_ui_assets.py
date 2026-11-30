"""The old dashboard scripts must stay retired."""

from pathlib import Path


def test_embedded_ui_only_ships_generated_and_widget_scripts() -> None:
    assets = Path(__file__).resolve().parents[1] / "crates/bosn-service/src/ci/ui/assets"
    assert {path.name for path in assets.glob("*.js")} == {
        "console-panel.js",
        "explorer.js",
        "novnc.js",
        "shared.js",
        "system-panel.js",
        "widget.js",
    }
    page = (assets / "explorer.html").read_text()
    assert 'src="/local-ui/explorer.js"' in page
    assert 'href="/local-ui/explorer.css"' in page
    assert "https://" not in page
