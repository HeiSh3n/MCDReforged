"""
Tests of this port for what the tests of upstream do not cover: Info, and the handler classes as the base classes of plugins
"""
import copy
import re
import unittest

from mcdreforged.api.types import Info, InfoSource, InfoActionFlag, InfoFilter, ServerInformation, ServerHandler
from mcdreforged.handler.abstract_server_handler import AbstractServerHandler
from mcdreforged.handler.impl import AbstractMinecraftHandler, VanillaHandler, BukkitHandler, BungeecordHandler
from mcdreforged.utils.exception import IllegalStateError


class InfoTest(unittest.TestCase):
	def test_fields(self):
		info = Info(InfoSource.SERVER, 'raw')
		self.assertIs(InfoSource.SERVER, info.source)
		self.assertEqual('raw', info.raw_content)
		self.assertEqual((None, None, None, None, None, None), (info.hour, info.min, info.sec, info.content, info.player, info.logging_level))
		self.assertEqual(InfoActionFlag.default(), info.action_flag)
		self.assertGreater(Info(InfoSource.CONSOLE, '').id, info.id)
		self.assertTrue(info.is_from_server and not info.is_from_console and not info.is_player and not info.is_user)

		info.player, info.content, info.hour = 'Steve', 'hi', 12
		self.assertEqual(('Steve', 'hi', 12), (info.player, info.content, info.hour))
		self.assertTrue(info.is_player and info.is_user)
		info.source = InfoSource.CONSOLE
		self.assertTrue(info.is_from_console and not info.is_player and info.is_user)
		self.assertRaises(ValueError, setattr, info, 'source', 5)

		info = Info(InfoSource.CONSOLE, 'x', id=7, hour=1, min=2, sec=3, content='c', player='p', logging_level='INFO', action_flag=InfoActionFlag.hidden())
		self.assertEqual((7, 1, 2, 3, 'c', 'p', 'INFO'), (info.id, info.hour, info.min, info.sec, info.content, info.player, info.logging_level))
		self.assertEqual(InfoActionFlag.send_to_server | InfoActionFlag.process, info.action_flag)

	def test_action_flag(self):
		info = Info(InfoSource.CONSOLE, '!!MCDR')
		self.assertTrue(info.should_send_to_server())
		info.cancel_send_to_server()
		self.assertFalse(info.should_send_to_server())
		self.assertEqual(InfoActionFlag.echo_to_console | InfoActionFlag.process, info.action_flag)
		info.action_flag = InfoActionFlag.discarded()
		self.assertEqual(InfoActionFlag(0), info.action_flag)
		info.action_flag |= InfoActionFlag.send_to_server
		self.assertTrue(info.should_send_to_server())
		self.assertRaises(TypeError, setattr, info, 'action_flag', 3)

	def test_eq_and_repr(self):
		a = Info(InfoSource.SERVER, 'raw', id=3)
		b = Info(InfoSource.SERVER, 'raw', id=3)
		self.assertEqual(a, b)
		b.content = 'x'
		self.assertNotEqual(a, b)
		self.assertNotEqual(a, 'raw')
		self.assertRaises(TypeError, hash, a)
		self.assertEqual(
			"Info(source=<InfoSource.SERVER: 0>, raw_content='raw', id=3, hour=None, min=None, sec=None, content=None, player=None, "
			"logging_level=None, action_flag={!r})".format(InfoActionFlag.default()),
			repr(a)
		)

	def test_not_finalized(self):
		info = Info(InfoSource.CONSOLE, '!!MCDR')
		self.assertRaises(IllegalStateError, info.get_command_source)
		self.assertRaises(IllegalStateError, info.to_command_source)

	def test_server_information(self):
		information = ServerInformation()
		self.assertEqual((None, None, None), (information.version, information.ip, information.port))
		information.version, information.ip, information.port = '1.21.4', '127.0.0.1', 25565
		for other in (information.copy(), copy.copy(information)):
			self.assertIsNot(information, other)
			self.assertEqual(('1.21.4', '127.0.0.1', 25565), (other.version, other.ip, other.port))
		information.clear()
		self.assertEqual((None, None, None), (information.version, information.ip, information.port))

	def test_info_filter(self):
		self.assertRaises(NotImplementedError, InfoFilter().filter_server_info, Info(InfoSource.SERVER, ''))

		class MyFilter(InfoFilter):
			def filter_server_info(self, info):
				return 'spam' not in info.content

		info = Info(InfoSource.SERVER, 'spam', content='spam')
		self.assertIs(False, MyFilter().filter_server_info(info))


class HandlerTest(unittest.TestCase):
	def test_class_tree(self):
		for cls in (AbstractServerHandler, AbstractMinecraftHandler, VanillaHandler, BukkitHandler, BungeecordHandler):
			self.assertTrue(issubclass(cls, ServerHandler))
		self.assertTrue(issubclass(BukkitHandler, AbstractMinecraftHandler))
		self.assertFalse(issubclass(BungeecordHandler, AbstractMinecraftHandler))
		self.assertRaises(NotImplementedError, ServerHandler().get_name)
		self.assertRaises(NotImplementedError, AbstractServerHandler.get_content_parsing_formatter)
		self.assertIsInstance(VanillaHandler.get_content_parsing_formatter(), re.Pattern)
		self.assertRaises(TypeError, VanillaHandler().parse_server_stdout, 123)

	def test_subclass_hooks(self):
		calls = []

		class MyHandler(VanillaHandler):
			def get_name(self):
				return 'my_handler'

			@classmethod
			def get_content_parsing_formatter(cls):
				calls.append('content')
				return re.compile(r'<(?P<hour>\d+)-(?P<min>\d+)-(?P<sec>\d+)> (?P<logging>\w+) \| (?P<content>.*)')

			@classmethod
			def get_player_message_parsing_formatter(cls):
				calls.append('player')
				return [re.compile(r'(?P<name>[^ ]+) says (?P<message>.*)')]

			def validate_player_name(self, name):
				return name.startswith('P_')

		handler = MyHandler()
		self.assertEqual('my_handler', handler.get_name())
		info = handler.parse_server_stdout('<01-02-03> WARN | P_Steve says hello')
		self.assertEqual((1, 2, 3, 'WARN', 'P_Steve', 'hello'), (info.hour, info.min, info.sec, info.logging_level, info.player, info.content))
		info = handler.parse_server_stdout('<01-02-03> INFO | Steve says hello')
		self.assertEqual((None, 'Steve says hello'), (info.player, info.content))
		self.assertRaises(ValueError, handler.parse_server_stdout, '[09:00:00] [Server thread/INFO]: hi')
		# like upstream, the formatters are asked for once per class
		self.assertEqual(['content', 'player'], calls)

		# the name validation is asked from the object
		joined = handler.parse_server_stdout('<01-02-03> INFO | P_Alex[/127.0.0.1:1] logged in with entity id 1 at (1.0, 2.0, 3.0)')
		self.assertEqual('P_Alex', handler.parse_player_joined(joined))
		joined = handler.parse_server_stdout('<01-02-03> INFO | Alex[/127.0.0.1:1] logged in with entity id 1 at (1.0, 2.0, 3.0)')
		self.assertIsNone(handler.parse_player_joined(joined))
		self.assertEqual('vanilla_handler', VanillaHandler().get_name())
		self.assertEqual('Steve', VanillaHandler().parse_server_stdout('[09:00:00] [Server thread/INFO]: <Steve> hi').player)

	def test_parse_format(self):
		class OldStyleHandler(AbstractMinecraftHandler):
			@classmethod
			def get_content_parsing_formatter(cls):
				return ('[{hour:d}:{min:d}:{sec:d}] [{dummy}/{logging}]: {content}', '({hour:d}.{min:d}.{sec:d}) {{{logging}}} {content}')

		handler = OldStyleHandler()
		self.assertEqual('old_style_handler', handler.get_name())
		info = handler.parse_server_stdout('[09:00:01] [Server thread/INFO]: <Steve> hello')
		self.assertEqual((9, 0, 1, 'INFO', 'Steve', 'hello'), (info.hour, info.min, info.sec, info.logging_level, info.player, info.content))
		info = handler.parse_server_stdout('(10.20.30) {WARN} Done (1.0s)! For help, type "help"')
		self.assertEqual((10, 20, 30, 'WARN'), (info.hour, info.min, info.sec, info.logging_level))
		self.assertTrue(handler.test_server_startup_done(info))
		self.assertRaises(ValueError, handler.parse_server_stdout, 'something else')

	def test_super_calls(self):
		class MyHandler(BukkitHandler):
			def parse_server_stdout(self, text):
				info = super().parse_server_stdout(text)
				info.content = info.content.upper()
				return info

			@classmethod
			def _get_server_stdout_raw_result(cls, text):
				return super()._get_server_stdout_raw_result(text.replace('~', ''))

			@classmethod
			def format_message(cls, message, *, server_information=None):
				return '"<{}>"'.format(message)

			def test_rcon_started(self, info):
				return super().test_rcon_started(info) or info.content == 'RCON'

		handler = MyHandler()
		info = handler.parse_server_stdout('[00:11:34 INFO]: ~[world_nether]<Steve> ~rcon')
		self.assertEqual(('Steve', 'RCON', '[00:11:34 INFO]: [world_nether]<Steve> rcon'), (info.player, info.content, info.raw_content))
		self.assertTrue(handler.test_rcon_started(info))
		information = ServerInformation()
		self.assertEqual('tellraw Steve "<hi>"', handler.get_send_message_command('Steve', 'hi', information))
		information.version = '1.16.5'
		self.assertEqual('execute at @p run tellraw @a "<hi>"', handler.get_broadcast_message_command('hi', information))
		self.assertEqual('tellraw @a "hi"', BukkitHandler().get_broadcast_message_command('hi', ServerInformation()))
		self.assertEqual('"hi"', BukkitHandler.format_message('hi'))

		class MyProxy(BungeecordHandler):
			def test_server_startup_done(self, info):
				return info.content == 'up'

		info = MyProxy().parse_server_stdout('00:00:01 [INFO] up')
		self.assertTrue(MyProxy().test_rcon_started(info))
		self.assertFalse(BungeecordHandler().test_rcon_started(info))


if __name__ == '__main__':
	unittest.main()
