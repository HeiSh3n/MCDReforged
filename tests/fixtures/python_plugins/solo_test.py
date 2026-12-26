import asyncio
import os
import threading
import traceback

from mcdreforged.api.all import *

PLUGIN_METADATA = {
	'id': 'solo_test',
	'version': '1.2.3',
	'name': 'Solo Test',
	'description': {'en_us': 'A solo plugin', 'zh_cn': '单文件插件'},
	'author': 'tester',
	'link': 'https://example.com',
	'dependencies': {'mcdreforged': '>=2.0.0', 'python': '>=3.9'},
}
MARKER = 'first'


def record(text: str):
	with open('events.log', 'a', encoding='utf8') as f:
		f.write(text + '\n')


def plugin_id_in_context():
	psi = ServerInterface.psi_opt()
	return None if psi is None else psi.get_self_metadata().id


# the plugin is known while its module is being imported
record('solo:import:{}'.format(type(ServerInterface.psi_opt()).__name__))


class Config(Serializable):
	name: str = 'default'
	count: int = 3


@event_listener('solo_test.custom')
def on_custom(server, a, b):
	record('solo:custom:{}:{}:{}'.format(type(server).__name__, a, b))


@event_listener(MCDRPluginEvents.PLAYER_LEFT, priority=10)
def decorated_player_left(server, player):
	record('solo:decorated_player_left:' + player)


@new_thread('SoloThread')
def threaded():
	record('solo:thread:{}:{}'.format(threading.current_thread().name, plugin_id_in_context()))


async def coroutine_task():
	await asyncio.sleep(0.01)
	return 'coro:{}:{}'.format(threading.current_thread().name, plugin_id_in_context())


async def async_command(source: CommandSource, context: CommandContext):
	await asyncio.sleep(0.01)
	# a task that the coroutine makes works for the plugin as well
	nested = await asyncio.create_task(coroutine_task())
	source.reply('async ok {} {} {}'.format(threading.current_thread().name, plugin_id_in_context(), nested))


sleeper_done = threading.Event()


def sleeper():
	sleeper_done.wait(120)


def blocking_command(source: CommandSource):
	import time
	time.sleep(2.6)  # too long for the task executor
	source.reply('block done ' + threading.current_thread().name)


async def blocking_coroutine_command(source: CommandSource):
	import time
	time.sleep(2.6)  # a coroutine that does not yield: nothing else runs in the event loop
	source.reply('block async done')


def selftest(server: PluginServerInterface):
	assert server.MCDR is True
	assert isinstance(server, PluginServerInterface) and isinstance(server, ServerInterface)
	meta = server.get_self_metadata()
	assert (meta.id, str(meta.version), meta.name) == ('solo_test', PLUGIN_METADATA['version'], 'Solo Test'), meta
	assert meta.get_description('zh_cn') == '单文件插件'
	assert 'solo_test' in server.logger.name, server.logger.name
	server.logger.info('solo selftest %s', 'begins')
	server.logger.debug('a debug message that is not shown')
	# plugins hang their own things on the objects of MCDR, which are plain python objects upstream
	server.own_attribute = meta.own_attribute = 'kept'
	assert server.own_attribute == meta.own_attribute == 'kept'

	# the instances
	assert ServerInterface.si().MCDR and ServerInterface.get_instance() is not None and ServerInterface.si_opt() is not None
	assert ServerInterface.psi().get_self_metadata().id == 'solo_test'
	basic = server.as_basic_server_interface()
	assert type(basic) is ServerInterface, type(basic)
	assert basic.as_plugin_server_interface().get_self_metadata().id == 'solo_test'
	assert 'solo_test' in basic.logger.name

	# translations
	server.register_translation('en_us', {'solo_test': {'hello': 'Hello {0}', 'named': 'Hi {name}'}})
	assert server.tr('solo_test.hello', 'Bob') == 'Hello Bob'
	assert server.tr('solo_test.named', name='Al') == 'Hi Al'
	assert server.tr('solo_test.missing') == 'solo_test.missing'
	assert server.has_translation('solo_test.hello') and not server.has_translation('solo_test.missing')
	assert server.rtr('solo_test.hello', 'X').to_plain_text() == 'Hello X'
	text = server.tr('solo_test.hello', RText('R', RColor.red))
	assert isinstance(text, RTextBase) and text.to_plain_text() == 'Hello R', text
	assert server.get_mcdr_language() == 'en_us'
	assert server.get_mcdr_config()['language'] == 'en_us'

	# the plugins
	assert 'solo_test' in server.get_plugin_list(), server.get_plugin_list()
	assert server.get_plugin_metadata('mcdreforged').id == 'mcdreforged'
	assert server.get_plugin_metadata('nope') is None
	assert server.get_plugin_type('solo_test') == PluginType.solo
	assert server.get_plugin_type('mcdreforged') == PluginType.builtin
	assert server.get_plugin_file_path('solo_test').replace('\\', '/') == 'plugins/solo_test.py'
	assert server.get_plugin_instance('solo_test').MARKER == MARKER
	assert set(server.get_all_metadata()) >= {'mcdreforged', 'python', 'solo_test'}
	assert server.get_plugin_metadata('python').name.startswith('Python 3.')

	# the data folder and the config
	folder = server.get_data_folder()
	assert os.path.isdir(folder) and folder.replace('\\', '/') == 'config/solo_test', folder
	config_path = os.path.join(folder, 'config.json')
	if os.path.isfile(config_path):
		os.remove(config_path)
	config = server.load_config_simple(default_config={'a': 1, 'b': 'x'}, echo_in_console=False)
	assert config == {'a': 1, 'b': 'x'} and os.path.isfile(config_path), config
	config['a'] = 2
	server.save_config_simple(config)
	config = server.load_config_simple(default_config={'a': 1, 'b': 'x', 'c': None})
	assert config == {'a': 2, 'b': 'x', 'c': None}, config
	typed_path = os.path.join(folder, 'typed.yml')
	if os.path.isfile(typed_path):
		os.remove(typed_path)
	typed = server.load_config_simple('typed.yml', target_class=Config, echo_in_console=False)
	assert isinstance(typed, Config) and (typed.name, typed.count) == ('default', 3), typed
	typed.count = 5
	server.save_config_simple(typed, 'typed.yml')
	assert server.load_config_simple('typed.yml', target_class=Config).count == 5
	try:
		server.open_bundled_file('x.txt')
	except FileNotFoundError:
		pass
	else:
		raise AssertionError('a solo plugin has no bundled file')

	# permission and preference
	server.set_permission_level('Steve', 'admin')
	assert server.get_permission_level('Steve') == 3
	assert server.get_permission_level(server.get_player_command_source('Steve')) == 3
	assert server.get_plugin_command_source().get_permission_level() == PermissionLevel.PLUGIN_LEVEL
	source = PluginCommandSource(server)
	assert source.get_server().MCDR and source.get_permission_level() == PermissionLevel.PLUGIN_LEVEL
	source.reply('a reply to the plugin command source')
	assert server.get_default_preference().language == 'en_us'
	assert server.get_preference('Steve').language == 'en_us'

	# threads and tasks
	assert not server.is_on_async_executor_thread()
	server.schedule_task(lambda: record('solo:scheduled:{}'.format(threading.current_thread().name)))
	future = server.schedule_task(coroutine_task(), block=True, timeout=10)
	assert future.result() == 'coro:AsyncTaskExecutor:solo_test', future.result()
	assert server.schedule_task(coroutine_task, block=True, timeout=10).result() == 'coro:AsyncTaskExecutor:solo_test'
	loop = server.get_event_loop()
	assert isinstance(loop, asyncio.AbstractEventLoop) and loop.is_running()
	threaded()
	threading.Thread(target=sleeper, name='SoloSleeper', daemon=True).start()

	# the server
	assert isinstance(server.is_server_running(), bool) and isinstance(server.is_server_startup(), bool)
	assert server.rcon_query('list') is None and not server.is_rcon_running()
	server.get_server_information()

	# what the plugin registers
	server.register_command(
		Literal('!!solo').
		runs(lambda src: src.reply('solo ok ' + MARKER)).
		then(Literal('async').runs(async_command)).
		then(Literal('block').runs(blocking_command)).
		then(Literal('block_async').runs(blocking_coroutine_command)).
		then(Text('x').runs(lambda src, ctx: src.reply('x=' + ctx['x'])))
	)
	server.register_help_message('!!solo', {'en_us': 'solo help', 'zh_cn': '帮助'})
	server.register_event_listener('solo_test.custom', lambda svr, a, b: record('solo:custom_later:{}'.format(a)), 2000)
	# the listeners do not get what is dispatched while the plugins are being loaded
	server.dispatch_event(LiteralEvent('solo_test.custom'), ('too early', 0))


def on_load(server: PluginServerInterface, old):
	record('solo:on_load:{}:{}'.format(MARKER, getattr(old, 'MARKER', None)))
	try:
		selftest(server)
		record('solo:selftest:ok')
	except Exception:
		record('solo:selftest:FAIL ' + traceback.format_exc().replace('\n', ' | '))


def on_unload(server: PluginServerInterface):
	sleeper_done.set()
	record('solo:on_unload:' + MARKER)


def on_mcdr_start(server: PluginServerInterface):
	record('solo:on_mcdr_start')
	server.dispatch_event(LiteralEvent('solo_test.custom'), ('A', 2))


async def on_server_startup(server: PluginServerInterface):
	await asyncio.sleep(0.01)
	record('solo:on_server_startup:{}:{}'.format(threading.current_thread().name, plugin_id_in_context()))


def on_info(server: PluginServerInterface, info: Info):
	if not info.is_user and info.content.startswith('[echo]'):
		record('solo:on_info:' + info.content)


def on_user_info(server: PluginServerInterface, info: Info):
	record('solo:on_user_info:{}:{}:{}'.format(info.player, info.content, threading.current_thread().name))
	server.reply(info, 'got it')
	assert info.get_server().MCDR and info.get_command_source().get_server().MCDR


def on_player_joined(server: PluginServerInterface, player: str, info: Info):
	record('solo:on_player_joined:' + player)


def on_player_left(server: PluginServerInterface, player: str):
	record('solo:on_player_left:' + player)


def on_server_stop(server: PluginServerInterface, return_code: int):
	record('solo:on_server_stop:{}'.format(return_code))


async def on_mcdr_stop(server: PluginServerInterface):
	await asyncio.sleep(0.05)
	record('solo:on_mcdr_stop')
