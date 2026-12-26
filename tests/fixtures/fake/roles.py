"""只在临时测试目录记录角色投递的必要字段，模拟预检成功、启动失败及不同技能通道。"""
import json
import os
import sys
from pathlib import Path

log, delivery, native = sys.argv[1:]
for line in sys.stdin:
    request = json.loads(line)
    method = request.get('method')
    params = request.get('params', {})
    result = {}
    error = None
    record = {'method': method, 'pid': os.getpid()}
    if method == 'initialize':
        result = {
            'protocol_version': params['protocol_version'],
            'agent': {'name': 'role-fixture', 'version': '0.1.0'},
            'capabilities': {
                'permission_requests': False, 'questions': False, 'cancel': True,
                'set_model': False, 'set_mode': False, 'set_thinking': False,
                'resume': True, 'fork': False, 'external_mcp': False,
                'native_skills': native == 'native', 'banzi_tools': delivery,
                'live_tool_update': True, 'reports_cost': False, 'list_models': True,
            },
        }
    elif method == 'models/list':
        result = {'models': [{'id': params.get('options', {}).get('catalog', 'default')}]}
    elif method == 'session/start':
        for key in ('cwd', 'system_prompt', 'add_dirs', 'skill_dirs', 'deny_actions', 'resume'):
            record[key] = params[key]
        # 只记录专用测试变量和布尔校验结果，避免将进程环境或凭据写入测试记录。
        if 'FIXTURE_ROLE' in os.environ:
            record['role'] = os.environ['FIXTURE_ROLE']
            record['env_sent_in_request'] = 'env' in params
            record['home_matches'] = os.environ['BANZI_HOME'] == params['cwd']
            record['project_tools_in_path'] = any(p.endswith('/main/tools') for p in os.environ['PATH'].split(os.pathsep))
        record['tools'] = [t['name'] for t in params['tools']]
        record['servers'] = list(params['mcp_servers'])
        if params.get('options', {}).get('fail_start'):
            error = {'code': -32004, 'message': '模拟引擎启动失败'}
        else:
            result = {'session_id': 'test-role'}
    elif method == 'session/prompt':
        record['content'] = params['content']
        result = {'stop_reason': 'end_turn'}
    with Path(log).open('a', encoding='utf-8') as out:
        print(json.dumps(record), file=out)
    reply = {'jsonrpc': '2.0', 'id': request['id']}
    reply['error' if error else 'result'] = error or result
    print(json.dumps(reply), flush=True)
    if method == 'shutdown':
        break
