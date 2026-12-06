"""Data-root selection for the opt-in Windows smoke tools."""
import os
from pathlib import Path


def config_root():
    base = Path(os.environ['APPDATA'])
    if os.path.lexists(base / '.hivedock-local-migration'):
        raise RuntimeError('Resolve the local HiveDock migration before running smoke tools')
    current, legacy = base / 'hivedock', base / 'agent-manager'
    existing = [path for path in (current, legacy) if os.path.lexists(path)]
    if any(not path.is_dir() for path in existing):
        raise RuntimeError('HiveDock data root is not an accessible directory')
    if len(existing) == 2 and not current.samefile(legacy):
        raise RuntimeError('Two independent HiveDock data roots exist')
    return existing[0] if existing else current
