"""Publish a verified, private CLI export without replacing an earlier file."""
import os
from pathlib import Path
import tempfile


def save_new(path, data):
    destination = Path(path)
    # Keep incomplete data away from the requested name, including on process exit.
    output = tempfile.NamedTemporaryFile(dir=destination.parent, delete=False)
    temporary = Path(output.name)
    try:
        with output:
            if output.write(data) != len(data):
                raise OSError('Incomplete export')
            output.flush()
            os.fsync(output.fileno())
            output.seek(0)
            if output.read(len(data) + 1) != data:
                raise OSError('Export readback failed')
        # Windows rename and POSIX link both fail if another file won the race.
        if os.name == 'nt':
            temporary.rename(destination)
        else:
            os.link(temporary, destination)
    finally:
        temporary.unlink(missing_ok=True)
