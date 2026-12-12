import sys
from pathlib import Path

# The router is a single module next to this file; tests import it by name.
sys.path.insert(0, str(Path(__file__).resolve().parent))
