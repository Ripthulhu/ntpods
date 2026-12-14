"""Assemble the private Windows runtime for the AirPods updater and service commands."""
import hashlib
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import urllib.request
import zipfile

PYTHON = ('https://www.python.org/ftp/python/3.13.12/python-3.13.12-embed-amd64.zip',
          '76f238f606250c87c6beac75dccd35ee99070a13490555936abb6cb64ecce3d0')
SERIAL = ('https://files.pythonhosted.org/packages/07/bc/587a445451b253b285629263eb51c2d8e9bcea4fc97826266d186f96f558/pyserial-3.5-py2.py3-none-any.whl',
          'c4451db6ba391ca6ca299fb3ec7bae67a5c55dde170964c7a14ceefec02f2cf0')
HERE = Path(__file__).resolve().parent


def archive(cache, url, expected):
    cache.mkdir(parents=True, exist_ok=True)
    file = cache / url.rsplit('/', 1)[1]
    if not file.exists():
        with tempfile.TemporaryDirectory(dir=cache) as folder:
            download = Path(folder) / file.name
            with urllib.request.urlopen(url, timeout=60) as response, download.open('wb') as stream:
                shutil.copyfileobj(response, stream)
            if hashlib.sha256(download.read_bytes()).hexdigest() != expected:
                raise RuntimeError(f'Unexpected download for {file.name}')
            download.replace(file)
    if hashlib.sha256(file.read_bytes()).hexdigest() != expected:
        raise RuntimeError(f'Unexpected cached archive {file}')
    return zipfile.ZipFile(file)


def prepare(destination):
    import os
    cache = Path(os.environ['LOCALAPPDATA']) / 'NTPods' / 'BuildTools'
    destination.mkdir(parents=True)
    with archive(cache, *PYTHON) as runtime, archive(cache, *SERIAL) as serial:
        runtime.extractall(destination)
        serial.extractall(destination)
    (destination / 'python313._pth').write_text('python313.zip\n.\ndongle\n', encoding='ascii')
    shutil.copyfile(HERE / 'service.py', destination / 'service.py')
    shutil.copytree(HERE / 'dongle', destination / 'dongle', ignore=shutil.ignore_patterns('__pycache__'))
    subprocess.run([destination / 'python.exe', '-I', '-B', '-X', 'utf8', destination / 'service.py', '--self-test'],
                   check=True)


if __name__ == '__main__':
    prepare(Path(sys.argv[1]).resolve())
