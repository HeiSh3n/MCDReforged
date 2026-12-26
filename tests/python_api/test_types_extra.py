"""
Tests of this port for the plain classes of the plugin API
"""
import unittest

from mcdreforged.api.all import *
from mcdreforged.permission.permission_level import PermissionLevelItem
from mcdreforged.plugin.plugin_event import MCDREvent
from mcdreforged.plugin.meta.schema import Person


class PermissionLevelTest(unittest.TestCase):
	def test_constants(self):
		self.assertEqual((0, 1, 2, 3, 4), (PermissionLevel.GUEST, PermissionLevel.USER, PermissionLevel.HELPER, PermissionLevel.ADMIN, PermissionLevel.OWNER))
		self.assertEqual([0, 1, 2, 3, 4], PermissionLevel.LEVELS)
		self.assertEqual(['guest', 'user', 'helper', 'admin', 'owner'], PermissionLevel.NAMES)
		self.assertEqual((4, 0, 3, 4, 4, 4), (
			PermissionLevel.MAXIMUM_LEVEL, PermissionLevel.MINIMUM_LEVEL, PermissionLevel.MCDR_CONTROL_LEVEL,
			PermissionLevel.PHYSICAL_SERVER_CONTROL_LEVEL, PermissionLevel.CONSOLE_LEVEL, PermissionLevel.PLUGIN_LEVEL,
		))
		self.assertEqual(['0 (guest)', '1 (user)', '2 (helper)', '3 (admin)', '4 (owner)'], list(map(str, PermissionLevel.INSTANCES)))

	def test_from_value(self):
		self.assertEqual(PermissionLevelItem('admin', 3), PermissionLevel.from_value('admin'))
		self.assertEqual(3, PermissionLevel.from_value(3).level)
		self.assertEqual('helper', PermissionLevel.from_value('2').name)
		self.assertRaises(ValueError, PermissionLevel.from_value, 5)
		self.assertRaises(ValueError, PermissionLevel.from_value, '9')
		self.assertRaises(TypeError, PermissionLevel.from_value, 'boss')
		self.assertRaises(TypeError, PermissionLevel.from_value, 1.5)
		self.assertIsNone(PermissionLevel.get_level('boss'))
		self.assertEqual(1, PermissionLevel.get_level('user').level)
		item = PermissionLevel.from_value('user')
		self.assertEqual("PermissionLevelItem(name='user', level=1)", repr(item))
		self.assertLess(item, PermissionLevel.from_value('admin'))
		self.assertEqual(1, len({item, PermissionLevel.from_value(1)}))


class EventTest(unittest.TestCase):
	def test_events(self):
		event = LiteralEvent('my.event')
		self.assertEqual('my.event', event.id)
		self.assertIsInstance(event, PluginEvent)
		self.assertEqual("LiteralEvent(id='my.event')", repr(event))

		class MyEvent(PluginEvent):
			def __init__(self):
				super().__init__('my.own')
				self.extra = 1

		self.assertEqual(('my.own', 1), (MyEvent().id, MyEvent().extra))
		self.assertEqual("MyEvent(id='my.own', extra=1)", repr(MyEvent()))

	def test_mcdr_events(self):
		self.assertIsInstance(MCDRPluginEvents.GENERAL_INFO, MCDREvent)
		self.assertIs(MCDRPluginEvents.GENERAL_INFO, MCDRPluginEvents.GENERAL_INFO)
		self.assertEqual(('mcdr.general_info', 'on_info'), (MCDRPluginEvents.GENERAL_INFO.id, MCDRPluginEvents.GENERAL_INFO.default_method_name))
		self.assertEqual(('mcdr.plugin_loaded', 'on_load'), (MCDRPluginEvents.PLUGIN_LOADED.id, MCDRPluginEvents.PLUGIN_LOADED.default_method_name))
		self.assertEqual("MCDREvent(id='mcdr.user_info', default_method_name='on_user_info')", repr(MCDRPluginEvents.USER_INFO))
		events = MCDRPluginEvents.get_event_list()
		self.assertEqual(12, len(events))
		self.assertIs(MCDRPluginEvents.GENERAL_INFO, events[0])
		self.assertIs(MCDRPluginEvents.PLUGIN_UNLOADED, events[-1])
		self.assertTrue(MCDRPluginEvents.contains_id('mcdr.server_startup'))
		self.assertFalse(MCDRPluginEvents.contains_id('my.event'))


class MetadataTest(unittest.TestCase):
	SAMPLE = {
		'id': 'example_plugin',
		'version': '1.0.0',
		'name': RText('Sample Plugin'),
		'description': {
			'en_us': 'Sample plugin for MCDR',
			'zh_cn': 'MCDR 的示例插件',
		},
		'author': ['Fallen_Breath'],
		'link': 'https://github.com/MCDReforged/MCDReforged',
		'dependencies': {
			'mcdreforged': '>=1.0.0',
		},
		'entrypoint': 'example_plugin.entry',
		'archive_name': 'MyExamplePlugin-v{version}',
		'resources': ['my_resource_folder', 'another_resource_file'],
	}

	def test_sample(self):
		meta = Metadata(self.SAMPLE)
		self.assertEqual(meta, Metadata.create(self.SAMPLE))
		self.assertEqual(1, len({meta, Metadata.create(self.SAMPLE)}))
		self.assertEqual(('example_plugin', 'Sample Plugin', 'example_plugin.entry'), (meta.id, meta.name, meta.entrypoint))
		self.assertEqual(Version('1.0.0'), meta.version)
		self.assertEqual({'en_us': 'Sample plugin for MCDR', 'zh_cn': 'MCDR 的示例插件'}, meta.description)
		self.assertEqual('Sample plugin for MCDR', meta.get_description('en_us'))
		self.assertEqual('MCDR 的示例插件', meta.get_description('zh_cn'))
		with RTextMCDRTranslation.language_context('zh_cn'):
			self.assertEqual('MCDR 的示例插件', meta.get_description_rtext().to_plain_text())
		self.assertEqual(['Fallen_Breath'], meta.author)
		self.assertEqual([Person('Fallen_Breath')], meta.authors)
		self.assertEqual(('Fallen_Breath', None), (meta.authors[0].name, meta.authors[0].email))
		self.assertEqual('https://github.com/MCDReforged/MCDReforged', meta.link)
		self.assertEqual('https://github.com/MCDReforged/MCDReforged', meta.links.homepage)
		self.assertIsNone(meta.maintainers)
		self.assertIsNone(meta.license)
		self.assertEqual(['mcdreforged'], list(meta.dependencies.keys()))
		self.assertTrue(meta.dependencies['mcdreforged'].accept('2.0.0'))
		self.assertFalse(meta.dependencies['mcdreforged'].accept('0.9.0'))
		self.assertEqual('MyExamplePlugin-v{version}', meta.archive_name)
		self.assertEqual(['my_resource_folder', 'another_resource_file'], meta.resources)
		data = meta.to_dict()
		self.assertEqual(('example_plugin', '1.0.0', {'mcdreforged': '>=1.0.0'}), (data['id'], data['version'], data['dependencies']))
		self.assertEqual([{'name': 'Fallen_Breath', 'email': None, 'homepage': None}], data['authors'])
		self.assertTrue(repr(meta).startswith("Metadata(id='example_plugin', version="), repr(meta))

	def test_minimum(self):
		meta = Metadata({'id': 'abc'})
		self.assertEqual(('abc', 'abc', 'abc', Version('0.0.0'), None, {}), (meta.id, meta.name, meta.entrypoint, meta.version, meta.description, meta.dependencies))
		self.assertIsNone(meta.get_description())
		self.assertRaises(ValueError, meta.get_description_rtext)
		self.assertEqual('text', Metadata({'id': 'abc', 'description': 'text'}).get_description())
		self.assertRaises(ValueError, Metadata, {'name': 'no id'})
		self.assertRaises(ValueError, Metadata, {'id': 'abc', 'entrypoint': 'other.module'})
		self.assertRaises(TypeError, Metadata, {'id': 'abc', 'name': 123})
		self.assertRaises(TypeError, Metadata, 'abc')


class MiscTest(unittest.TestCase):
	def test_preference_item(self):
		item = PreferenceItem(language='zh_cn')
		self.assertEqual('zh_cn', item.language)
		self.assertEqual({'language': 'zh_cn'}, item.serialize())
		self.assertEqual('en_us', PreferenceItem.deserialize({'language': 'en_us'}).language)
		self.assertIsInstance(item, Serializable)

	def test_plugin_type(self):
		self.assertEqual(['builtin', 'solo', 'packed', 'directory', 'linked_directory'], [plugin_type.name for plugin_type in PluginType])

	def test_command_sources(self):
		self.assertTrue(issubclass(PlayerCommandSource, InfoCommandSource))
		self.assertTrue(issubclass(ConsoleCommandSource, InfoCommandSource))
		self.assertTrue(issubclass(InfoCommandSource, CommandSource))
		self.assertTrue(issubclass(PluginCommandSource, CommandSource))
		self.assertFalse(issubclass(PluginCommandSource, InfoCommandSource))

		class MySource(CommandSource):
			def get_permission_level(self):
				return 2

			def get_preference(self):
				return PreferenceItem(language='zh_cn')

			def reply(self, message, **kwargs):
				pass

		class MyPlayerSource(PlayerCommandSource):
			pass

		source = MySource()
		self.assertFalse(source.is_player or source.is_console)
		self.assertTrue(MyPlayerSource().is_player)
		self.assertTrue(source.has_permission(2) and not source.has_permission_higher_than(2))
		text = RTextMCDRTranslation.from_translation_dict({'en_us': 'hello', 'zh_cn': '你好'})
		with source.preferred_language_context():
			self.assertEqual('你好', text.to_plain_text())
		self.assertRaises(NotImplementedError, MyPlayerSource().get_info)


class OwnAttributesTest(unittest.TestCase):
	def test_plugins_can_keep_their_own_attributes(self):
		# upstream's classes are plain python classes: plugins hang their own things on the objects
		for obj in [Literal('a'), Text('b'), RText('c'), RTextList('d'), LiteralEvent('e'), SimpleCommandBuilder()]:
			obj.own_attribute = [1]
			self.assertEqual([1], obj.own_attribute, type(obj))


if __name__ == '__main__':
	unittest.main()
