"""
What the tests of upstream do not cover of the python module of the port
"""
import copy
import unittest

from mcdreforged.api.all import *
import mcdreforged


class RTextExtraTestCase(unittest.TestCase):
	def test_modules(self):
		from mcdreforged.minecraft.rtext.text import RText as RText2
		from mcdreforged.api.rtext import RText as RText3
		self.assertIs(RText, RText2)
		self.assertIs(RText, RText3)
		self.assertIs(RText, mcdreforged.RText)
		self.assertIs(RAction, RClickAction)
		self.assertEqual('mcdreforged.minecraft.rtext.text', RText.__module__)
		self.assertIn('RText', mcdreforged.api.all.__all__)

	def test_shortcuts_and_operators(self):
		text = RText('a', RColor.red).c(RAction.run_command, '/say hi').h('hover', 1)
		self.assertEqual(
			{
				'text': 'a', 'color': 'red',
				'clickEvent': {'action': 'run_command', 'value': '/say hi'},
				'hoverEvent': {'action': 'show_text', 'value': ['', {'text': 'hover'}, {'text': '1'}]},
			},
			text.to_json_object(),
		)
		self.assertIs(text, text.set_color(RColor.blue))
		self.assertIs(text, RTextBase.from_any(text))
		self.assertEqual('abc', (text + 'b' + RText('c')).to_plain_text())
		self.assertEqual('xa', ('x' + text).to_plain_text())
		self.assertIsInstance(text + 'b', RTextList)
		self.assertEqual('a', str(text))
		self.assertEqual(RText('a'), RText('a'))
		self.assertNotEqual(RText('a'), RText('b'))
		self.assertNotEqual(RText('a'), RTextList('a'))
		with self.assertRaises(TypeError):
			text.set_click_event(RAction.run_command)
		with self.assertRaises(TypeError):
			text.set_hover_text(RHoverText('x'))
		self.assertEqual("RText(text='a', color=None, styles=set(), click_event=None, hover_event=None)", repr(RText('a')))

	def test_copy(self):
		text = RTextList('a', RText('b', styles=[RStyle.bold, RStyle.italic]))
		for copied in (text.copy(), copy.copy(text), copy.deepcopy(text)):
			self.assertIsInstance(copied, RTextList)
			self.assertEqual(text, copied)
			self.assertIsNot(text, copied)
		copied = text.copy().append('c')
		self.assertEqual('abc', copied.to_plain_text())
		self.assertEqual('ab', text.to_plain_text())
		self.assertEqual(2, len(text.children))
		self.assertFalse(text.is_empty())
		self.assertTrue(RTextList().is_empty())

	def test_join_and_format(self):
		self.assertEqual('a, b, 3', RTextBase.join(', ', ['a', RText('b'), 3]).to_plain_text())
		text = RTextBase.format('{0} and {x:.1f} and {0}', RText('a', RColor.red), x=1.25)
		self.assertIsInstance(text, RTextList)
		self.assertEqual('a and 1.2 and a', text.to_plain_text())
		self.assertEqual(['', {'text': 'a', 'color': 'red'}, {'text': ' and 1.2 and '}, {'text': 'a', 'color': 'red'}], text.to_json_object())

	def test_translation(self):
		text = RTextTranslation('some.key').arg('x', RText('y'), 3).fallback('nothing')
		self.assertEqual(
			{'translate': 'some.key', 'color': 'reset', 'with': ['x', {'text': 'y'}, 3], 'fallback': 'nothing'},
			text.to_json_object(),
		)
		self.assertEqual('some.key', text.to_plain_text())
		self.assertIsInstance(text, RText)
		self.assertNotIn('color', RTextTranslation('some.key', None).to_json_object())
		self.assertEqual('red', RTextTranslation('some.key', color=RColor.red).to_json_object()['color'])
		self.assertIsInstance(text.copy(), RTextTranslation)

	def test_mcdr_translation(self):
		# without a running MCDR the key is the text
		text = RTextMCDRTranslation('my.key', 1, a=2)
		self.assertEqual(('my.key', (1,), {'a': 2}), (text.translation_key, text.args, text.kwargs))
		self.assertEqual('my.key', text.to_plain_text())

		def translator(key, *args, _mcdr_tr_language, **kwargs):
			return RTextBase.format('{}:{}:{}:{}', key, _mcdr_tr_language, args[0], kwargs['a'])

		self.assertIs(text, text.set_translator(translator).set_color(RColor.green))
		self.assertEqual('my.key:en_us:1:2', text.to_plain_text())
		with RTextMCDRTranslation.language_context('zh_cn'):
			self.assertEqual('my.key:zh_cn:1:2', text.to_plain_text())
			self.assertEqual('my.key:zh_cn:1:2', RTextList(text).to_plain_text())
			self.assertEqual('my.key:zh_cn:1:2', text.copy().to_plain_text())
		self.assertEqual('§amy.key:en_us:1:2§r', text.to_legacy_text())

		text = RTextMCDRTranslation.from_translation_dict({'en_us': 'hello', 'zh_cn': RText('你好')})
		self.assertEqual('hello', text.to_plain_text())
		with RTextMCDRTranslation.language_context('zh_cn'):
			self.assertEqual('你好', str(text))

	def test_subclass(self):
		class MyText(RText):
			def __init__(self, number):
				super().__init__('number {}'.format(number), RColor.gold)

		class Custom(RTextBase):
			def to_json_object(self, **kwargs):
				return {'text': 'custom', 'bold': True}

			def to_plain_text(self):
				return 'custom'

		self.assertEqual({'text': 'number 3', 'color': 'gold'}, MyText(3).to_json_object())
		self.assertEqual('custom', str(Custom()))
		self.assertEqual('{"text":"custom","bold":true}', Custom().to_json_str())
		self.assertEqual(['', {'text': 'a'}, {'text': 'custom', 'bold': True}], RTextList('a', Custom()).to_json_object())

	def test_events(self):
		self.assertEqual(RClickRunCommand('/a'), RClickRunCommand('/a'))
		self.assertNotEqual(RClickRunCommand('/a'), RClickSuggestCommand('/a'))
		self.assertEqual("RClickRunCommand(command='/a')", repr(RClickRunCommand('/a')))
		self.assertIs(RClickRunCommand, RAction.run_command.event_class)
		self.assertEqual(RClickRunCommand('/a'), RClickRunCommand.from_json_value('/a'))
		self.assertEqual('/a', RClickRunCommand('/a').get_json_value(RTextJsonFormat.V_1_7))
		self.assertEqual('show_text', RHoverText('a').action.name)
		self.assertEqual('a', RHoverText(text='a').text.to_plain_text())
		self.assertEqual("RColorRGB(rgb='0x1234FC')", repr(RColorRGB.from_rgb(0x12, 0x34, 0xFC)))
		with self.assertRaises(ValueError):
			RColor.from_mc_value('nothing')
