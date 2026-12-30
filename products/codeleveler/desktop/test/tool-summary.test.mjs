import test from 'node:test';
import assert from 'node:assert/strict';
import * as presentation from '../src/presentation.mjs';

function summary(name, args, facts = {}) {
  const tool = { name, arguments: args, ...facts };
  return presentation.toolSummary(tool);
}

test('capability actions are unambiguous across live and serialized history', () => {
  for (const [args, label] of [
    [{action:'list'}, '查看可用能力'],
    [{action:'status', id:'browser'}, '查看 browser 能力'],
    [{action:'enable', id:'authoring'}, '启用 authoring 能力'],
  ]) {
    for (const status of ['running', 'success', 'failed']) {
      assert.equal(summary('capability', args, {status}).label, label);
      assert.equal(summary('capability', JSON.stringify(args), {status}).label, label);
    }
  }
});

test('summaries use exact tool IDs, never a shell command or tool-name substring to infer an operation', () => {
  for (const [name, args, label, target] of [
    ['command', {command:'cargo test'}, '执行', 'cargo test'],
    ['command', {command:'npm run dev',background:true}, '后台执行', 'npm run dev'],
    ['command', {command:'rm -f old\necho done'}, '执行', 'rm -f old ↵ echo done'],
    ['run_command', {program:'git',args:['status']}, '执行', 'git status'],
    ['read', {path:'Cargo.toml'}, '读取', 'Cargo.toml'],
    ['write', {path:'src/lib.rs',content:'a'}, '写入', 'src/lib.rs'],
    ['edit', {path:'src/main.rs',old_text:'a',new_text:'b'}, '编辑', 'src/main.rs'],
    ['edit_file', {path:'a'}, '编辑', 'a'],
    ['delete_file', {path:'a'}, '删除', 'a'],
    ['move_file', {from:'a',to:'b'}, '移动', 'a → b'],
    ['wait_task', {}, '等待后台任务', ''],
    ['browser_tab', {action:'navigate',url:'https://user:x@github.com/org?q=private#x'}, '打开', 'github.com'],
    ['computer_act', {action:'open_app',app_id:'com.apple.Terminal'}, '打开终端', ''],
    ['computer_act', {action:'key', key:'s', modifiers:['command']}, '按下', '⌘ + S'],
    ['computer_observe', {action:'screenshot'}, '获取屏幕截图', ''],
    ['schedule_manage', {action:'create'}, '创建定时任务', ''],
    ['worker_inspect', {action:'wait'}, '等待子任务', ''],
    ['mcp__a.b_server__read_file', {command:'private'}, 'MCP · a.b_server / read_file', ''],
    ['external_command_preview', {path:'private'}, 'external_command_preview', ''],
    ['自定义工具', {}, '自定义工具', ''],
  ]) {
    const result = summary(name, args);
    assert.deepEqual([result.label,result.target], [label,target], name);
  }
  assert.equal(presentation.toolPresentationKind('external_command_preview'), 'generic');
  assert.equal(presentation.toolPresentationKind('report_review'), 'generic');
  assert.equal(presentation.toolPresentationKind('mcp__github__command'), 'mcp');
});

test('only the canonical tool-specific error envelope on a failed call may explain permission denial', () => {
  const preview = 'permission denied: accessibility (not trusted)\n[progress] Same failure again';
  const args = {action:'open_app',app_id:'com.apple.Terminal'};
  const failed = summary('computer_act', args, {preview,status:'failed'});
  assert.equal(failed.reason, '缺少辅助功能权限');
  assert.match(failed.advice, /系统设置.*辅助功能/);
  for (const status of ['unknown','cancelled','running','success']) {
    assert.equal(summary('computer_act', args, {preview,status}).reason, '');
  }
  assert.equal(summary('computer_observe', {}, {preview:'permission denied: screen_recording (denied)',status:'failed'}).reason, '缺少屏幕录制权限');
  assert.equal(summary('read', {path:'abc'}, {status:'failed',preview:'file not found: `abc`.'}).reason,'文件不存在');
  assert.equal(summary('command', {}, {status:'failed',exit_code:2,preview}).reason, '');
  for (const [name, output] of [['computer_act','Accessibility permission denied'],['mcp__s__read',preview],['computer_act','[progress] Same failure again']]) {
    const detail = summary(name, args, {status:'failed',preview:output});
    assert.doesNotMatch(detail.reason, /权限|permission|progress|Same failure/);
    assert.equal(detail.advice, '');
  }
});

test('untrusted names and invalid arguments stay bounded and never fabricate an action', () => {
  for (const name of [null, {}, 'constructor', '__proto__', 'mcp__<img>__a\u202Eb', 'mcp__x__'+'y'.repeat(5000)]) {
    for (const input of [null, 'bad json', [], 'null', {action:'constructor'}, {action:{}}]) {
      const {label,target} = summary(name, input);
      assert.equal(typeof label,'string');
      assert.ok(label.length > 0 && label.length < 160);
      assert.doesNotMatch(label, /undefined|null|<|>|\u202E/);
      assert.equal(target, '');
    }
  }
  assert.doesNotMatch(summary('capability', {action:'enable', id:null}).label, /null|undefined/);
  assert.equal(summary('browser_tab', {action:'navigate',url:'javascript:alert(1)'}).target, '');
  assert.ok(summary('command', {command:'x'.repeat(50000)}).target.endsWith('…'));
});

test('collapsed command targets and secondary activity surfaces never project embedded credentials', () => {
  const command = 'curl -H "Authorization: Bearer private" --password "private value" --api-key=private https://u:private@example.org/?token=private';
  const tool = {name:'command',arguments:{command}};
  assert.doesNotMatch(presentation.toolTarget(tool), /private/);
  assert.doesNotMatch(JSON.stringify(summary(tool.name, tool.arguments)), /private/);
  assert.doesNotMatch(JSON.stringify(presentation.browserActivity({name:'browser_tab',arguments:{url:'https://u:private@example.org?secret=private'},preview:'password=private'})), /private/);
});

test('safe details retain ordinary business output and mask secrets in structured arguments, text, and nested input', () => {
  const {safeToolArguments, safeToolText} = presentation;
  const business = '[progress] building project...\nSame failure again\n[progress] Same failure again: verbatim';
  assert.equal(safeToolText(business), business);
  assert.equal(safeToolText('\x1b[31mhello\x1b[0m\tworld\n\u202E'), 'hello\tworld\n');
  for (const text of [
    'OPENAI_API_KEY=private', 'token: private', 'curl --token private', 'authorization: Bearer private',
    'https://u:private@example.org/path?access_token=private', 'password="private value"', 'GITHUB_TOKEN=private',
    '-----BEGIN PRIVATE KEY-----\nprivate\n-----END PRIVATE KEY-----',
    '{"password":"private","nested":{"apiKey":"private"}}',
  ]) {
    assert.doesNotMatch(safeToolText(text), /private/);
  }
  for (const [name, args] of [
    ['browser_act',{action:'fill',text:'private'}],
    ['computer_act',{action:'type',text:'private'}],
    ['computer_act',{action:'set_value',value:'private'}],
    ['command',{command:'curl --token private',env:{ACCESS_TOKEN:'private'}}],
    ['run_command',{program:'curl',args:['--token','private']}],
    ['mcp__s__call',{x:[{apiKey:'private',cookie:'private',password:['private'],clipboard:'private'}]}],
    ['secret_apply',{secret_ref:'private'}],
  ]) {
    const tool = {name,arguments:args};
    const original = JSON.stringify(tool);
    const details = safeToolArguments(tool);
    assert.doesNotMatch(details, /private/);
    assert.doesNotThrow(() => JSON.parse(details));
    assert.equal(safeToolArguments({...tool,arguments:JSON.stringify(args)}),details);
    assert.doesNotMatch(JSON.stringify(summary(name,args)),/private/);
    assert.equal(JSON.stringify(tool),original);
  }
  assert.doesNotMatch(safeToolArguments({name:'computer_act',arguments:'{"text":"private'}),/private/);
  assert.equal(JSON.parse(safeToolArguments({name:'custom',arguments:{text:business}})).text,business);
});

test('masking credentials in a header never erases the rest of the command or response', () => {
  for (const text of [
    'curl -H "Authorization: Bearer private" https://example.org/kept',
    'curl --cookie "private" https://example.org/kept',
    'curl --user=u:private https://example.org/kept',
    '{"authorization":"Bearer private","safe":"kept"}',
    'curl https://a/?key=private&signature=private&test=kept',
    'password=part\\ private kept',
    'echo SECRET_KEY=private kept',
  ]) {
    const masked = presentation.safeToolText(text);
    assert.doesNotMatch(masked, /private/);
    assert.match(masked, /kept/);
  }
  const secret = {name:'computer_verify',arguments:{expect:[{element:{value_equals:'private'}}]}};
  assert.doesNotMatch(presentation.safeToolArguments(secret), /private/);
  assert.equal(presentation.safeToolText('git status -u all'), 'git status -u all');
});

test('legacy tool ids remain useful and structured output cannot reveal nested secret values', () => {
  assert.equal(summary('replace', {path:'a'}).label, '编辑');
  assert.equal(summary('create_checkpoint', {}).label, '创建检查点');
  assert.equal(summary('create_skill', {}).label, '创建技能');
  const raw = JSON.stringify({safe:'unchanged', password:{only:'private'}, nested:[{accessToken:['private']}]});
  const masked = presentation.safeToolText(raw);
  assert.doesNotMatch(masked,/private/);
  assert.equal(JSON.parse(masked).safe,'unchanged');
  assert.equal(presentation.safeToolText(' { "progress": "Same failure again" } '), ' { "progress": "Same failure again" } ');
});

test('large immutable events only parse their write content once across unrelated updates', () => {
  const args = JSON.stringify({path:'a',content:'x'.repeat(50000)});
  const tool = {name:'write',status:'running',arguments:args};
  let parsed = 0;
  const parse = JSON.parse;
  JSON.parse = (...inputs) => {
    if (inputs[0] === args) parsed++;
    return parse(...inputs);
  };
  try {
    for (let i = 0; i < 10; i++) assert.equal(presentation.toolSummary(tool).target,'a');
    assert.equal(parsed,1);
    assert.equal(presentation.toolSummary({...tool,status:'failed'}).reason,'文件操作失败');
  } finally {
    JSON.parse = parse;
  }
});

test('legacy argv masks an entire credential argument before joining, even with spaces', () => {
  for (const argv of [
    ['--password', 'fake pass word'], ['--password=fake pass word'],
    ['--cookie', 'session=fake pass word'], ['--cookie=session=fake pass word'],
    ['-b','session=fake pass word'],
  ]) {
    const args = {program:'echo', args:[...argv,'kept']};
    for (const input of [args, JSON.stringify(args)]) {
      const tool = {name:'run_command', arguments:input};
      for (const text of [presentation.toolSummary(tool).target, presentation.toolTarget(tool), presentation.safeToolArguments(tool)]) {
        assert.doesNotMatch(text,/fake|pass word|\bword\b/);
        assert.match(text,/kept/);
        assert.match(text,/已脱敏/);
      }
    }
  }
});

test('cookie assignments and curl short cookie options are hidden across command and clipboard projections', () => {
  for (const command of ['curl --cookie=session=fakepass kept', 'curl -b "session=fakepass" kept', "curl -b 'session=fakepass; user=private' kept"]) {
    const tool = {name:'command', arguments:{command}};
    for (const text of [presentation.toolSummary(tool).target, presentation.toolTarget(tool),
      presentation.safeToolArguments(tool),presentation.safeToolText(command)]) {
      assert.doesNotMatch(text, /fakepass|private/);
      assert.match(text,/kept/);
    }
  }
  assert.equal(presentation.safeToolText('git switch -b feature'), 'git switch -b feature');
});

test('curl short user options hide the complete credential without masking git status options', () => {
  const cases = [
    ['command', {command:'curl -uUSER:fakepass kept'}],
    ['command', {command:'curl -u"USER:fakepass private" kept'}],
    ['command', {command:"curl -u 'USER:fakepass private' kept"}],
    ['run_command', {program:'curl',args:['-uUSER:fakepass private','kept']}],
    ['run_command', {program:'curl',args:['-u','USER:fakepass private','kept']}],
  ];
  for (const [name, args] of cases) {
    const tool = {name,arguments:JSON.stringify(args)};
    for (const text of [presentation.toolSummary(tool).target, presentation.toolTarget(tool),
      presentation.safeToolArguments(tool), presentation.safeToolArguments(tool, {preserveFormatting:true}),
      presentation.safeToolText(args.command ?? tool.arguments)]) {
      assert.doesNotMatch(text,/USER|fakepass|private/);
      assert.match(text,/已脱敏/);
      assert.match(text,/kept/);
    }
  }
  assert.equal(summary('command', {command:'git status -u all'}).target,'git status -u all');
  assert.equal(summary('run_command', {program:'git',args:['status','-u','all']}).target,'git status -u all');
});

test('oauth bearer flags are masked before rendering and copying, including historical argv', () => {
  for (const args of [{command:'curl --oauth2-bearer fakepass kept'}, {command:'curl --oauth2-bearer="fakepass private" kept'},
    {program:'curl',args:['--oauth2-bearer','fakepass private','kept']}]) {
    const tool = {name:args.program ? 'run_command':'command',arguments:JSON.stringify(args)};
    for (const text of [presentation.toolSummary(tool).target, presentation.safeToolArguments(tool),
      presentation.safeToolText(args.command ?? tool.arguments)]) {
      assert.doesNotMatch(text,/fakepass|private/);
      assert.match(text,/已脱敏/);
      assert.match(text,/kept/);
    }
  }
});
