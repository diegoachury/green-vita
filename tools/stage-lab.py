"""Prepare a separate Cargo workspace. Never rewrite the installed identity in place."""
from pathlib import Path
import shutil
import sys

src = Path(__file__).resolve().parents[1]
out = Path(sys.argv[1]).resolve()
out.mkdir(parents=True, exist_ok=False)
for folder in ['.cargo','src','tools','assets','vita-stubs','testdata']:
    shutil.copytree(src / folder, out / folder)
shutil.copytree(src / 'static-lab', out / 'static')
shutil.copy2(src / 'build.rs', out)
for filename in ('Cargo.toml', 'Cargo.lock'):
    text = (src / filename).read_text()
    assert text.count('name = "green-vita"') == 1
    text = text.replace('name = "green-vita"', 'name = "greenvita-51"')
    text = text.replace('title_id = "GREENVITA"', 'title_id = "GVLAB0001"')
    text = text.replace('title_name = "GreenVita"', 'title_name = "greenvita-51"')
    (out / filename).write_text(text)
for path in (out / 'src/i18n').glob('*.ftl'):
    lab = (src / 'assets/lab-i18n' / path.name).read_text()
    path.write_text(path.read_text().replace('GreenVita', 'greenvita-51') + '\n' + lab)
