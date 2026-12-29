"""Real PTY half of bot-ux-clients.mjs. Run only inside its temporary fixture."""
from pathlib import Path
import json
import os
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[4] / 'scripts'))
from pty_dogfood import Pty

home = Path(os.environ['HOME']).resolve()
workspace = Path.cwd().resolve()
profile = Path(os.environ['LEVELER_HOME']).resolve()
if (not home.name.startswith('desktop-journeys-') or workspace not in (home / 'workspace', home / 'project-b')
        or profile != home / 'leveler' or not re.search(
            r'^base_url="http://127\.0\.0\.1:\d+"$', (profile / 'config.toml').read_text(), re.M)):
    raise RuntimeError('Expected an isolated Desktop Bot journey')

phase, folder = sys.argv[1:]
binary = os.environ['LEVELER_BINARY']
term = Pty([binary, '--repo', str(workspace), 'tui', '--permission', 'request-approval'],
           dict(os.environ), 110, 34)


def snapshot(name):
    (Path(folder) / f'{phase}-{name}.txt').write_text(term.screen.text())


def expect(text, name=None):
    # First paint may include a cold daemon attach for this workspace.
    if not term.wait_for(text, 25):
        raise AssertionError(f'Expected {text} in {phase}')
    if name:
        snapshot(name)


def command(name):
    term.write('/' + name)
    term.key('\r')


def paste(text):
    term.write('\033[200~' + text + '\033[201~')


try:
    expect('CodeLeveler')
    if phase == 'joint':
        for line in sys.stdin:
            step = json.loads(line)
            for key in step.get('keys', []):
                term.key(key)
            if step.get('expect'):
                expect(step['expect'])
            if 'frame' in step:
                snapshot(step['frame'])
            print('ok', flush=True)
    elif phase == 'create':
        for index, description in enumerate(['Review docs', '']):
            command('bots')
            expect('CLI reader')
            term.key('c')
            expect('新建 Bot', f'form-{index}')
            if description:
                paste(description)
                expect(description)
            term.key('\r')
            # The directory also briefly says “Created Bot <name>”.
            # Wait for both the bound chat header and its live composer.
            expect(' · Bot ' + (description or '通用助手') + ' · ')
            expect('输入消息，/ 查看命令', f'chat-{index}')
    elif phase == 'resume':
        # The zero-input Bot lives in the no-project context; open that
        # placement explicitly from this project-host TUI.
        command('bot project no-project')
        command('bot Review docs')
        expect('Typography checked', 'history')
        expect('Bot Review docs')
    elif phase == 'manage':
        command('bots')
        expect('CLI guide', 'list')
        # Filter to the CLI-created Bot, then open its edit form. Under BWD
        # the form keeps only name/role/default project/model/permission.
        term.key('/')
        paste('CLI guide')
        expect('CLI guide', 'search')
        term.key('\r')
        term.key('e')
        expect('编辑 Bot')
        expect('名称', 'edit')
        term.key('\x15')
        paste('Updated guide')
        expect('Updated guide')
        term.key('\r')
        expect('已更新 Bot', 'saved')
        for subcommand in ('bot-tasks', 'bot-workers', 'bot-automations'):
            term.key('\033')
            if not term.wait_for('CodeLeveler', 3):
                term.key('\033')
            expect('CodeLeveler')
            command(subcommand + ' Updated guide')
            expect({'bot-tasks': 'Check links', 'bot-workers': 'Worker',
                    'bot-automations': 'Future review'}[subcommand], subcommand)
        term.key('g')
        expect('授权无人值守运行与外部操作', 'grant')
        term.key('\033')
        expect('g 授权', 'cancel-grant')
    elif phase in ('regrant', 'regrant-inbox'):
        command('bots')
        if phase == 'regrant':
            expect('Updated guide')
            term.key('I')
            expect('暂无待处理事项', 'disabled-inbox')
            term.key('\033', '\033')
            expect('CodeLeveler')
            command('bot-automations Updated guide')
            expect('需要授权')
            term.key('g')
        else:
            expect('待我处理 1', 'total')
            term.key('I')
            expect('1/1  重新授权', 'inbox')
            term.key('\r')
        expect('授权无人值守运行与外部操作')
        expect('Changed schedule', 'scope')
        term.key('y')
        expect('已授权', 'disabled' if phase == 'regrant' else 'enabled')
        if phase == 'regrant-inbox':
            term.key('\033')
            expect('暂无待处理事项', 'cleared')
    elif phase == 'group':
        command('bots')
        expect('Updated guide')
        term.key('N')
        expect('创建群组', 'new-menu')
        term.key('\033[B', '\r')
        expect('新建群组')
        term.write('Readers')
        term.key('\t', ' ', '\t', ' ')
        expect('Readers', 'members')
        term.key('\r')
        expect('手动指定', 'created')
        term.key('e', '\033OQ')
        expect('协作模式')
        term.key(' ', ' ', '\t', ' ')
        expect('负责人协调', 'leader')
        term.key('\r')
        expect('负责人协调')
        term.wait_stable(.3, 2)
        snapshot('updated')
        term.key('f', 'f')
        expect('f 群组')
        expect('Readers', 'filter')
        term.key('/')
        paste('Readers')
        expect('/ Readers', 'search')
        term.key('\r', '\033', '\033')
        expect('f 全部', 'all')
    elif phase == 'watch':
        command('bots')
        expect('待我处理 1')
        term.key('I')
        expect('1/1  查看审批', 'ready')
        if not term.wait_for('暂无待处理事项', 40):
            raise AssertionError('Approval stayed in the inbox after Desktop resolution')
        snapshot('cleared')
    elif phase == 'worker':
        command('bot-tasks Updated guide')
        expect('Check links', 'task')
        term.key('w')
        expect('Inspect links', 'detail')
        term.key('\033', '\033')
        expect('CodeLeveler')
        command('bots')
        expect('待我处理 1', 'total')
        term.key('I')
        expect('1/1  查看审批', 'inbox')
        term.key('\r')
        expect('拒绝', 'approval')
        term.key('\033')
        term.wait_stable(.3, 2)
        snapshot('denied')
    elif phase == 'english':
        term.resize(80, 24)
        for subcommand in ('bot-tasks', 'bot-workers', 'bot-automations'):
            command(subcommand)
            expect('Updated guide', subcommand + '-picker')
            term.key('\r')
            expect({'bot-tasks': 'Bot Tasks', 'bot-workers': 'Bot Workers',
                    'bot-automations': 'Bot Automations'}[subcommand])
            if subcommand == 'bot-automations':
                expect('Updated guide')
                expect('Changed schedule')
            snapshot(subcommand)
            term.key('\033')
            if 'CodeLeveler' not in term.screen.text():
                term.key('\033')
            expect('CodeLeveler')
    else:
        raise ValueError('Unsupported acceptance phase')
    print(phase + ' passed')
except Exception:
    snapshot('failure')
    raise
finally:
    term.close()
