python -m venv .venv; if [ -d .venv/Scripts ]; then p=.venv/Scripts/python; else p=.venv/bin/python; fi; $p -m pip install -q -r requirements.txt
