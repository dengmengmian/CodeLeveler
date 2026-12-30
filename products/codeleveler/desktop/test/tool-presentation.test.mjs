import test from 'node:test';
import assert from 'node:assert/strict';
import {
  activityClass,
  activityLabel,
  approvalPresentation,
  compactToolText,
  isClarificationTool,
  isStandaloneTool,
  parseMcpToolName,
  standaloneTools,
  toolActivity,
  toolLabel,
  toolNames,
  toolPresentation,
  toolPresentationKind,
} from '../src/tool-presentation.mjs';
import {
  conversationItems,
  groupExploration,
  groupExecutionRounds,
  isCommandTool,
  isEditTool,
  isExplorationTool,
  processActivityLabel,
  toolSummary,
} from '../src/presentation.mjs';

test('known tools use bounded Chinese presentation names', () => {
  const expected = {
    bash: '运行命令',
    read_file: '查看文件',
    write: '写入文件',
    web_search: '网页搜索',
    spawn_agent: '创建子智能体',
    update_plan: '更新计划',
    todo_write: '更新待办',
    task: '任务委派（不支持）',
    view_file: '查看文件',
    read_image: '查看图片',
    search_web: '网页搜索',
    web_navigate: '浏览网页',
  };
  for (const [name, label] of Object.entries(expected)) {
    const metadata = toolPresentation({ name });
    assert.equal(metadata.label, label, name);
    assert.match(metadata.label, /[\u4e00-\u9fff]/u, `${name} must not expose an English internal identifier`);
    assert.equal(toolLabel(name), label);
    assert.equal(toolLabel({ name }), label);
    assert.equal(toolNames[name], label);
  }
});

test('toolPresentationKind preserves the existing classification vocabulary', () => {
  assert.equal(toolPresentationKind('mcp__docs__search'), 'mcp');
  assert.equal(toolPresentationKind('bash'), 'command');
  assert.equal(toolPresentationKind('run_command'), 'command');
  assert.equal(toolPresentationKind('read_file'), 'read');
  assert.equal(toolPresentationKind('edit'), 'edit');
  assert.equal(toolPresentationKind('apply_patch'), 'edit');
  assert.equal(toolPresentationKind('web_fetch'), 'web');
  assert.equal(toolPresentationKind('grep'), 'search');
  assert.equal(toolPresentationKind('spawn_agent'), 'subagent');
  assert.equal(toolPresentationKind('wait_task'), 'job');
  assert.equal(toolPresentationKind('update_goal'), 'goal');
  assert.equal(toolPresentationKind('update_plan'), 'todo');
  assert.equal(toolPresentationKind('todo_write'), 'todo');
  assert.equal(toolPresentationKind('deliver'), 'deliver');
  assert.equal(toolPresentationKind('totally_unknown'), 'generic');
});

test('toolActivity preserves the reference process categories', () => {
  assert.equal(toolActivity('bash'), 'commands');
  assert.equal(toolActivity('read'), 'read');
  assert.equal(toolActivity('view_file'), 'read');
  assert.equal(toolActivity('view_image'), 'readImage');
  assert.equal(toolActivity('search_web'), 'webSearch');
  assert.equal(toolActivity('browser_navigate'), 'webFetch');
  assert.equal(toolActivity('grep'), 'search');
  assert.equal(toolActivity('spawn_agent'), 'tools');
  assert.equal(activityLabel('read'), '已读取文件');
  assert.equal(activityLabel('unknown-activity'), '已调用工具');
});

test('standalone rules keep independent interactions separate', () => {
  for (const name of ['update_plan', 'todo_write', 'update_goal', 'spawn_agent', 'report_review', 'task_manage', 'worker_create']) {
    assert.equal(isStandaloneTool(name), true, name);
    assert.equal(standaloneTools.has(name), true, name);
  }
  assert.equal(isStandaloneTool('read_file'), false);
  assert.equal(isStandaloneTool('request_user_input'), true);
  assert.equal(isStandaloneTool('ask_user'), true);
  assert.equal(isClarificationTool('request_user_input'), true);
  assert.equal(isClarificationTool('ask_user'), true);
  assert.equal(isClarificationTool('read_file'), false);
  assert.equal(standaloneTools.has('request_user_input'), false);
});

test('unknown tools produce bounded, sanitized text and never leak raw identifiers', () => {
  const unknown = toolPresentation({ name: 'unknown_internal_tool' });
  assert.equal(unknown.label, '工具调用');
  assert.equal(unknown.kind, 'generic');
  assert.equal(unknown.activity, 'tools');
  assert.equal(unknown.standalone, false);
  assert.equal(unknown.clarification, false);
  assert.equal(toolLabel({ name: '' }), '工具调用');
  assert.equal(toolLabel({}), '工具调用');
  assert.equal(toolLabel(null), '工具调用');
  assert.equal(compactToolText('a'.repeat(300)).length, 120);
  assert.ok(compactToolText('a'.repeat(300)).endsWith('…'));
  const noisyName = 'bad\u001b[31mname\u0000' + 'x'.repeat(400);
  assert.equal(toolPresentation({ name: noisyName }).label, '工具调用');
  const noisySummary = toolSummary({ name: noisyName, arguments: '{}', status: 'running' });
  assert.equal(noisySummary.label, '工具调用');
  assert.ok(!/[\u0000-\u001f]/.test(noisySummary.label));
  for (const name of ['unknown_internal_tool', 'a'.repeat(300), 'undefined', 'null']) {
    const tool = { name, arguments: '{}', status: 'running' };
    const summary = toolSummary(tool);
    assert.equal(summary.label, '工具调用', `${name} summary uses the same Chinese fallback as toolLabel`);
    assert.equal(summary.label, toolLabel(tool));
    assert.equal(summary.label, approvalPresentation({ tool: name }).toolLabel);
    assert.equal(summary.target, '');
  }
});

test('MCP labels use the protocol server/tool fallback and ignore unsourced title fields', () => {
  assert.deepEqual(parseMcpToolName('mcp__docs__search'), { server: 'docs', tool: 'search' });
  assert.equal(parseMcpToolName('mcp__docs'), null);
  assert.equal(parseMcpToolName(undefined), null);
  const fallback = toolPresentation({ name: 'mcp__docs__search' });
  assert.equal(fallback.kind, 'mcp');
  assert.equal(fallback.activity, 'tools');
  assert.equal(fallback.label, 'MCP · docs / search');
  assert.deepEqual(fallback.mcp, { server: 'docs', tool: 'search' });
  assert.equal(fallback.title, '');

  const titled = {
    name: 'mcp__docs__search',
    title: '  Docs\n\tSearch  ',
    tool_title: '工具标题',
    toolTitle: '另一个标题',
    metadata: { title: '知识库检索' },
    tool_metadata: { title: '元数据标题' },
    toolMetadata: { title: '元数据标题二' },
    arguments: '{"title":"untrusted model argument"}',
  };
  const metadata = toolPresentation(titled);
  assert.equal(metadata.label, 'MCP · docs / search', 'title fields have no trusted protocol source');
  assert.equal(metadata.title, '');
  assert.equal(toolLabel(titled), 'MCP · docs / search');
  assert.equal(titled.title, '  Docs\n\tSearch  ', 'input metadata must not be mutated');

  const longName = `mcp__${'s'.repeat(200)}__${'t'.repeat(200)}`;
  const bounded = toolLabel({ name: longName });
  assert.ok(bounded.length <= 120);
  assert.ok(bounded.endsWith('…'));
  const sanitized = toolLabel({ name: 'mcp__sk-abcdefghijklmnop__search' });
  assert.ok(sanitized.includes('[已脱敏]'));
  assert.ok(!sanitized.includes('sk-abcdefghijklmnop'));
});

test('agent and bot shared tools expose one deterministic, frozen metadata source', () => {
  const sharedTools = ['read_file', 'grep', 'write', 'web_search', 'load_skill', 'update_plan', 'request_user_input', 'spawn_agent', 'task'];
  const first = sharedTools.map(name => toolPresentation({ name }));
  const second = sharedTools.map(name => toolPresentation({ name }));
  assert.deepEqual(first, second);
  for (const entry of first) assert.ok(Object.isFrozen(entry));
  assert.deepEqual(first, sharedTools.map(name => toolPresentation(name)));
  const agentTool = { name: 'mcp__shared__lookup', title: '共享工具' };
  const botTool = { name: 'mcp__shared__lookup', metadata: { title: '共享工具' } };
  assert.deepEqual(toolPresentation(agentTool), toolPresentation(botTool));
  assert.equal(toolPresentation(agentTool).label, 'MCP · shared / lookup');
  assert.equal(toolPresentation(agentTool).title, '');
  assert.equal(agentTool.title, '共享工具');
});

test('activityClass and grouping semantics stay unchanged', () => {
  assert.equal(activityClass('apply_patch'), 'edit');
  assert.equal(activityClass('edit_file'), 'edit');
  assert.equal(activityClass('read_file'), 'read');
  assert.equal(activityClass('grep'), 'search');
  assert.equal(activityClass('list_files'), 'search');
  assert.equal(activityClass('bash'), 'command');
  assert.equal(activityClass('npm test'), 'command');
  assert.equal(activityClass('git_diff'), 'other');
  assert.equal(activityClass('web_search'), 'search');
  assert.equal(isExplorationTool('read_file'), true);
  assert.equal(isEditTool('write'), true);
  assert.equal(isCommandTool('bash'), true);

  assert.equal(
    groupExploration([
      { id: 'a', name: 'read_file', arguments: '{"path":"a.txt"}', status: 'ok', seq: 1 },
      { id: 'b', name: 'grep', arguments: '{"pattern":"x"}', status: 'ok', seq: 2 },
    ])[0].label,
    '读取 1 次 · 搜索 1 次',
  );
  assert.equal(processActivityLabel([
    { id: '1', name: 'read_file', status: 'ok' },
    { id: '2', name: 'read_file', status: 'ok' },
  ]), '已读取文件');
  assert.equal(processActivityLabel([
    { id: '1', name: 'read_file', status: 'ok' },
    { id: '2', name: 'grep', status: 'ok' },
  ]), '已读取文件并搜索代码');
  assert.equal(processActivityLabel([
    { id: '1', name: 'bash', status: 'ok' },
    { id: '2', name: 'read', status: 'ok' },
    { id: '3', name: 'web_search', status: 'ok' },
    { id: '4', name: 'grep', status: 'ok' },
  ]), '执行了命令，已读取文件，已搜索网页等');

  const rounds = groupExecutionRounds([
    { id: '1', name: 'read_file', status: 'success', modelStep: null },
    { id: '2', name: 'grep', status: 'success', modelStep: null },
    { id: '3', name: 'bash', status: 'success', modelStep: null },
    { id: '4', name: 'edit', status: 'success', modelStep: 2 },
    { id: '5', name: 'write', status: 'success', modelStep: 2 },
    { id: '6', name: 'read_file', status: 'running', modelStep: 3 },
  ]);
  assert.deepEqual(rounds.map(round => round.tools.map(tool => tool.id)), [['1'], ['2'], ['3'], ['4', '5'], ['6']]);
});

test('standalone tools stay addressable while ordinary tools fold together', () => {
  const items = conversationItems({
    messages: [{ id: 'u1', role: 'user', text: 'do it', seq: 0 }],
    tools: [
      { id: 't1', name: 'read_file', status: 'success', arguments: '{"path":"a"}', seq: 1, modelStep: 1, anchor: 'u1' },
      { id: 't2', name: 'grep', status: 'success', arguments: '{"pattern":"x"}', seq: 2, modelStep: 1, anchor: 'u1' },
      { id: 't3', name: 'update_plan', status: 'success', arguments: '{}', seq: 3, modelStep: 1, anchor: 'u1' },
      { id: 't4', name: 'read_file', status: 'success', arguments: '{"path":"b"}', seq: 4, modelStep: 1, anchor: 'u1' },
    ],
    thoughts: [],
    reviews: [],
    turnTerminals: [],
    turnErrors: [],
    approvals: [],
    status: 'running',
  });
  const executions = items.filter(item => item.kind === 'execution');
  assert.deepEqual(executions.map(item => item.execution.toolIds), [['t1', 't2'], ['t3'], ['t4']]);
});

test('tool summaries preserve failure semantics and mask command secrets', () => {
  const failed = toolSummary({
    name: 'read_file',
    arguments: '{"path":"missing.txt"}',
    status: 'failed',
    preview: 'file not found: `missing.txt`.',
  });
  assert.equal(failed.reason, '文件不存在');
  assert.equal(failed.advice, '请检查文件路径。');
  const mcpFailed = toolSummary({ name: 'mcp__srv__call', arguments: '{}', status: 'failed', preview: 'boom' });
  assert.equal(mcpFailed.reason, '服务调用失败');
  const command = toolSummary({
    name: 'bash',
    arguments: JSON.stringify({ command: 'curl -H "Authorization: Bearer sk-abcdefghijklmnop" https://example.com' }),
    status: 'success',
  });
  assert.equal(command.label, '执行');
  assert.ok(command.target.includes('[已脱敏]'));
  assert.ok(!command.target.includes('sk-abcdefghijklmnop'));
  assert.equal(toolSummary({ name: 'bash', arguments: '{"command":"ls"}', status: 'running' }).label, '执行');
  assert.equal(toolSummary({ name: 'read_file', arguments: '{"path":"a.txt"}', status: 'running' }).label, '读取');
  assert.equal(toolSummary({ name: 'update_plan', arguments: '{}', status: 'running' }).label, '更新计划');
  assert.equal(toolSummary({ name: 'computer_act', arguments: '{"action":"open_app","app_id":"com.apple.Terminal"}', status: 'running' }).label, '打开终端');
  assert.equal(toolSummary({ name: 'mcp__docs__search', arguments: '{}', status: 'running' }).label, 'MCP · docs / search');
});

test('approval presentation shows a Chinese tool name, trusted risks and scope, and redacted raw details', () => {
  const request = {
    id: 'req-1',
    call_id: 'call-1',
    tool: 'bash',
    summary: '运行测试脚本',
    command: 'curl -H "Authorization: Bearer sk-abcdefghijklmnop" https://example.com',
    risks: ['将执行本地命令', '会访问网络 sk-abcdefghijklmnop'],
    scope: '当前工作区',
    grant: { token: 'super-secret-value', scope: 'once' },
    reason_code: 'user_confirmation',
    requires_human_consent: false,
  };
  const before = JSON.stringify(request);
  const view = approvalPresentation(request);
  assert.equal(view.toolLabel, '运行命令');
  assert.equal(view.summary, '运行测试脚本');
  assert.deepEqual(view.risks, ['将执行本地命令', '会访问网络 [已脱敏]']);
  assert.equal(view.scope, '当前工作区');
  assert.ok(view.command.includes('[已脱敏]'));
  assert.ok(!view.command.includes('sk-abcdefghijklmnop'));
  assert.match(view.technical, /"tool"\s*:\s*"bash"/);
  assert.match(view.technical, /"reason_code"\s*:\s*"user_confirmation"/);
  assert.ok(view.technical.includes('[已脱敏]'));
  assert.ok(!view.technical.includes('super-secret-value'));
  assert.ok(!view.technical.includes('sk-abcdefghijklmnop'));
  assert.equal(JSON.stringify(request), before, 'approval input must not be mutated');
  assert.ok(Object.isFrozen(view));
  assert.ok(Object.isFrozen(view.risks));
  assert.deepEqual(approvalPresentation(request), view);
});

test('approval technical details keep full redacted long tails while the main card stays bounded', () => {
  const command = `curl -H "Authorization: Bearer sk-commandsecret123456" ${'c'.repeat(9000)} COMMAND_TAIL`;
  const summary = `${'s'.repeat(600)} SUMMARY_TAIL token=summarysecret123456`;
  const risk = `${'r'.repeat(240)} RISK_TAIL`;
  const scope = `工作区 ${'q'.repeat(240)} SCOPE_TAIL`;
  const request = {
    id: 'req-long',
    call_id: 'call-long',
    tool: 'bash',
    summary,
    command,
    risks: ['将执行本地命令', risk],
    scope,
    reason_code: 'project_binding_required',
    grant: {
      project_identity: 'sha256:project-identity',
      bindings: [
        { capability: 'FilesystemWrite', resource: { canonical_path: '/fixture/file', object_identity: 'object-a' } },
        { capability: 'CredentialUse', resource: { host: 'github.com' } },
      ],
      token: 'grantsecret123456',
    },
    requires_human_consent: false,
  };
  const before = JSON.stringify(request);
  const view = approvalPresentation(request);
  assert.equal(view.summary.length, 600);
  assert.ok(view.summary.endsWith('…'));
  assert.equal(view.command.length, 2000);
  assert.ok(view.command.endsWith('…'));
  assert.equal(view.risks[1].length, 240);
  assert.ok(view.risks[1].endsWith('…'));
  assert.equal(view.scope.length, 240);
  assert.ok(view.scope.endsWith('…'));
  for (const field of [view.toolLabel, view.summary, view.command, view.scope, ...view.risks]) {
    assert.ok(!field.includes('sk-commandsecret123456'));
    assert.ok(!field.includes('summarysecret123456'));
    assert.ok(!field.includes('grantsecret123456'));
  }
  assert.ok(view.technical.includes('[已脱敏]'));
  for (const secret of ['sk-commandsecret123456', 'summarysecret123456', 'grantsecret123456']) {
    assert.ok(!view.technical.includes(secret), `${secret} must stay redacted in technical details`);
  }
  for (const tail of ['COMMAND_TAIL', 'SUMMARY_TAIL', 'RISK_TAIL', 'SCOPE_TAIL', 'project_binding_required', 'sha256:project-identity', 'FilesystemWrite', 'canonical_path', 'CredentialUse', 'github.com']) {
    assert.ok(view.technical.includes(tail), `${tail} must remain visible in technical details`);
  }
  assert.match(view.technical, /"reason_code"\s*:\s*"project_binding_required"/);
  assert.ok(view.technical.length > 8000, 'technical details are not truncated at the old 8000-character cap');
  const structured = JSON.parse(view.technical);
  assert.ok(structured.command.includes('COMMAND_TAIL'));
  assert.ok(structured.command.includes('[已脱敏]'));
  assert.ok(structured.summary.includes('SUMMARY_TAIL'));
  assert.ok(structured.risks[1].endsWith('RISK_TAIL'));
  assert.ok(structured.scope.includes('SCOPE_TAIL'));
  assert.equal(structured.reason_code, 'project_binding_required');
  assert.equal(structured.grant.token, '[已脱敏]');
  assert.equal(structured.grant.project_identity, 'sha256:project-identity');
  assert.equal(structured.grant.bindings.length, 2);
  assert.equal(JSON.stringify(request), before, 'approval input must not be mutated');
});

test('approval scope only presents trusted human-readable scope and keeps authorization bindings in technical details', () => {
  const grant = {
    project_identity: 'sha256:project-identity',
    bindings: [
      { capability: 'RemoteMutate', resource: { remote_name: 'github', repository: 'sha256:repository-identity', canonical_url: 'https://github.com/owner/repo.git' } },
    ],
  };
  const request = {
    id: 'req-scope',
    tool: 'bash',
    summary: '推送远端仓库',
    command: 'git push github main',
    risks: ['将访问网络'],
    reason_code: 'grant_binding',
    grant,
  };
  const view = approvalPresentation(request);
  assert.equal(view.scope, '');
  const mainCopy = [view.toolLabel, view.summary, view.command, view.scope, ...view.risks].join('\n');
  for (const forbidden of ['sha256:', 'project-identity', 'bindings', 'RemoteMutate', 'repository-identity', 'canonical_url']) {
    assert.ok(!mainCopy.includes(forbidden), `${forbidden} must not masquerade as main approval copy`);
  }
  for (const detail of ['sha256:project-identity', 'bindings', 'RemoteMutate', 'github', 'grant_binding']) {
    assert.ok(view.technical.includes(detail), `${detail} stays visible in redacted technical details`);
  }
  assert.equal(approvalPresentation({ id: 'r1', tool: 'bash', scopes: ['当前工作区', '关联项目'] }).scope, '当前工作区、关联项目');
  assert.equal(approvalPresentation({ id: 'r2', tool: 'bash', scope: '仅本次命令' }).scope, '仅本次命令');
  assert.equal(approvalPresentation({ id: 'r3', tool: 'bash', grant: 'scope-from-string' }).scope, '');
  assert.equal(approvalPresentation({ id: 'r4', tool: 'bash', grant: { scope: 'once', target: '/tmp' } }).scope, '');
});

test('approval presentation bounds main fields while technical details keep full redacted payload', () => {
  const unknown = approvalPresentation({
    id: 'req-2',
    tool: 'x'.repeat(300),
    risks: ['r'.repeat(500)],
    command: 'c'.repeat(5000),
    grant: { scope: 123, tool: 'bash', mode: 'session', token: 't-secret' },
  });
  assert.equal(unknown.toolLabel, '工具调用');
  assert.equal(unknown.risks[0].length, 240);
  assert.equal(unknown.command.length, 2000);
  assert.equal(unknown.scope, '', 'grant fields are not trusted human-readable scope');
  assert.ok(unknown.technical.includes('r'.repeat(500)));
  assert.ok(unknown.technical.includes('c'.repeat(5000)));
  assert.ok(!unknown.technical.includes('t-secret'));
  assert.ok(unknown.technical.includes('[已脱敏]'));
  assert.equal(unknown.summary, '');

  const mcp = approvalPresentation({ id: 'req-3', tool: 'mcp__docs__search', title: '知识库检索', grant: { scope: 'once' } });
  assert.equal(mcp.toolLabel, 'MCP · docs / search');
  assert.equal(mcp.scope, '');
  assert.ok(!mcp.technical.includes('知识库检索'));
  assert.ok(mcp.technical.includes('once'));

  const many = approvalPresentation({
    id: 'req-4',
    tool: 'bash',
    risks: ['风险一', '风险二', ''].concat(Array.from({ length: 25 }, (_, index) => `风险 ${index + 3}`)),
  });
  assert.equal(many.risks.length, 27);
  assert.equal(many.risks[0], '风险一');
  assert.equal(JSON.parse(many.technical).risks.length, 27, 'structured risks are retained in technical details');
});
