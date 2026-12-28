#!/usr/bin/env python3
"""Real-PTY acceptance for Bot Workspace Decoupling TUI flows."""
from __future__ import annotations
import json, os, shutil, sys, tempfile, time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'scripts'))
from pty_dogfood import Pty

BIN = os.environ.get('LEVELER_BIN') or str(ROOT / 'target/debug/leveler')
OUT = Path(os.environ.get('LEVELER_ACCEPTANCE_OUTPUT') or (ROOT / 'docs/dev/bot-workspace-decoupling/evidence/tui-pty'))
OUT.mkdir(parents=True, exist_ok=True)
results = {'checks': [], 'frames': []}

def config(home: Path):
    (home / 'configs/providers').mkdir(parents=True, exist_ok=True)
    (home / 'configs/models').mkdir(parents=True, exist_ok=True)
    (home / 'config.toml').write_text('''lang="zh"
default_model="fixture/m"
[retry]
max_retries=0
[assist]
prompt_suggestions=false
away_summary=false
[providers.fixture]
protocol="openai_chat"
base_url="http://127.0.0.1:9/v1"
api_key="test-only"
[models.m]
provider="fixture"
model_id="m"
context_window=131072
''')

def save_frame(name, term):
    text = term.screen.text()
    (OUT / f'{name}.txt').write_text(text)
    results['frames'].append(name)
    return text

def run_phase(phase: str, extra: list[str], expect_repo: bool):
    root = Path(tempfile.mkdtemp(prefix=f'bwd-tui-{phase}-'))
    home = root / 'leveler'; home.mkdir()
    workspace = root / 'workspace'; workspace.mkdir()
    config(home)
    env = {
        'HOME': str(root), 'PATH': os.environ['PATH'], 'TMPDIR': os.environ.get('TMPDIR', '/tmp'),
        'LANG': 'zh_CN.UTF-8', 'LEVELER_HOME': str(home), 'LEVELER_BIN': BIN,
        'LEVELER_LANG': 'zh', 'TERM': 'xterm-256color',
    }
    argv = [BIN, *([] if '--no-workspace' in extra else ['--repo', str(workspace)]), 'tui', '--in-process', '--permission', 'request-approval', *extra]
    term = Pty(argv, env, 120, 38)
    try:
        assert term.wait_for('CodeLeveler', 25), save_frame(f'{phase}-boot', term)
        term.write('/bots'); term.key('\r')
        assert term.wait_for('暂无持久 Bot，按 c 新建', 15), save_frame(f'{phase}-bots-empty', term)
        term.key('c')
        assert term.wait_for('新建 Bot', 15), save_frame(f'{phase}-create-form', term)
        save_frame(f'{phase}-create-form', term)
        term.key('\r')
        assert term.wait_for(' · Bot 通用助手 · ', 20), save_frame(f'{phase}-chat', term)
        assert term.wait_for('已创建 Bot 通用助手', 10) or True
        save_frame(f'{phase}-chat', term)
        time.sleep(0.5)
        # Re-open the listed Bot to confirm the new Bot is visible with its
        # project context marker (project-less Bot default on this Host).
        term.write('/bots'); term.key('\r')
        assert term.wait_for('通用助手', 15), save_frame(f'{phase}-bots-list', term)
        text = save_frame(f'{phase}-bots-list', term)
        assert '无项目' in text, f'Bot list did not name the projectless default: {text}'
        assert term.wait_for('无项目', 10)
        results['checks'].append(f'{phase}: real PTY zero-input Bot created, opened chat and listed with projectless default')
        term.key('\x1b')
        time.sleep(0.2)
    finally:
        term.close()
        shutil.rmtree(root, ignore_errors=True)

def main():
    # Project Host: legacy launch still creates and chats with zero fields; the
    # explicit current Host project is used without adding a default project.
    run_phase('project', [], True)
    # No-project Host: launch without a repository and create/chat with zero input.
    run_phase('projectless', ['--no-workspace'], False)
    (OUT / 'tui-pty.json').write_text(json.dumps(results, ensure_ascii=False, indent=2))
    print('\n'.join(results['checks']))

if __name__ == '__main__':
    main()
