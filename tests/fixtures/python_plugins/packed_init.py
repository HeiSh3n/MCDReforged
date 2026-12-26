import traceback

from mcdreforged.api.all import *

from packed_test import util
from packed_test.util import record


def on_load(server: PluginServerInterface, old):
	try:
		with server.open_bundled_file('data.txt') as f:
			assert f.read().decode('utf8').strip() == 'bundled data'
		try:
			server.open_bundled_file('missing.txt')
		except FileNotFoundError:
			pass
		else:
			raise AssertionError('the file is not there')
		assert server.tr('packed_test.greeting', 'you') == 'Greetings, you'
		assert server.tr('packed_test.greeting', 'you', _mcdr_tr_language='zh_cn') == '你好，you'
		assert server.get_plugin_instance('solo_test').MARKER in ('first', 'second')
		assert server.get_plugin_type('packed_test') == PluginType.packed
		assert server.get_self_metadata().author == ['a', 'b'], server.get_self_metadata().author
		assert 'packed_test.mcdr' in util.__file__, util.__file__
		import importlib.metadata
		import mcdreforged
		assert importlib.metadata.version('mcdreforged') == mcdreforged.__version__ and mcdreforged.__version__[0] == '2'
		server.register_command(Literal('!!packed').runs(lambda src: src.reply(server.rtr('packed_test.greeting', 'cmd'))))
		record('packed:on_load:ok:' + util.NAME)
	except Exception:
		record('packed:on_load:FAIL ' + traceback.format_exc().replace('\n', ' | '))


def on_unload(server: PluginServerInterface):
	record('packed:on_unload')
