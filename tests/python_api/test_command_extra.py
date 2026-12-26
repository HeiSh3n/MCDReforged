"""
What the tests of upstream do not cover of the command classes of the port
"""
import gc
import unittest

from mcdreforged.api.command import *
from mcdreforged.api.types import CommandSource
from mcdreforged.command.builder.callback import CallbackError
from mcdreforged.command.builder.nodes.arguments import NumberNode, TextNode


class Source(CommandSource):
	def __init__(self, level=1):
		self.level = level
		self.replies = []

	def get_permission_level(self) -> int:
		return self.level

	def reply(self, message, **kwargs) -> None:
		self.replies.append(str(message))


class Point(ArgumentNode):
	"""An argument class of a plugin: `x,y`"""
	def parse(self, text: str) -> ParseResult:
		element = command_builder_utils.get_element(text)
		try:
			x, y = element.split(',')
			return ParseResult((int(x), int(y)), len(element))
		except ValueError:
			raise BadPoint('Bad point', len(element)) from None


class BadPoint(IllegalArgument):
	pass


class Even(Integer):
	"""A class of a plugin that inherits an argument class of MCDR"""
	def parse(self, text: str) -> ParseResult:
		result = super().parse(text)
		if result.value % 2 != 0:
			raise IllegalArgument('Not even', result.char_read)
		return result


def run(root, command, source=None):
	for execution in root._entry_execute(source if source is not None else Source(), command):
		execution.scheduled_callback.invoke()


class CommandExtraTestCase(unittest.TestCase):
	def test_modules(self):
		import mcdreforged
		from mcdreforged.command.builder.nodes.basic import Literal as Literal2
		from mcdreforged.command.builder import command_builder_utils as utils2
		self.assertIs(Literal, Literal2)
		self.assertIs(Literal, mcdreforged.Literal)
		self.assertIs(command_builder_util, command_builder_utils)
		self.assertIs(command_builder_utils, utils2)
		self.assertTrue(issubclass(UnknownRootArgument, UnknownArgument))
		self.assertTrue(issubclass(NumberOutOfRange, CommandSyntaxError))
		self.assertTrue(issubclass(Integer, NumberNode) and issubclass(QuotableText, Text) and issubclass(Text, TextNode))
		self.assertTrue(issubclass(CountingLiteral, Literal) and issubclass(Enumeration, ArgumentNode))
		self.assertEqual(('abc', 3), (command_builder_utils.get_element('abc de'), command_builder_utils.get_int('123 4')[1]))
		self.assertEqual((None, 2), command_builder_utils.get_int('ab cd'))
		self.assertEqual((1.5, 3), command_builder_utils.get_float('1.5'))
		self.assertEqual('a b', command_builder_utils.remove_divider_prefix('   a b'))

	def test_context(self):
		seen = []

		def callback(source, context: CommandContext):
			seen.append((source, dict(context), context.command, context.command_read, context.command_remaining, context.cursor))
			seen.append([str(node) for node in context.node_path])
			self.assertIsInstance(context, dict)
			self.assertIs(source, context.source)
			self.assertIsInstance(context.copy(), CommandContext)

		root = Literal('!!t').then(Text('名').then(Integer('n').runs(callback)))
		source = Source()
		run(root, '!!t 你好 12', source)
		self.assertEqual((source, {'名': '你好', 'n': 12}, '!!t 你好 12', '!!t 你好 12', '', 9), seen[0])
		self.assertEqual(["Literal '!!t'", 'Text <名>', 'Integer <n>'], seen[1])

	def test_unicode_errors(self):
		root = Literal('!!t').then(Text('a').then(Integer('n').runs(lambda: None)))
		with self.assertRaises(InvalidInteger) as cm:
			run(root, '!!t 你好 一二三 x')
		self.assertEqual(('!!t 你好 ', '!!t 你好 一二三', '一二三'), (cm.exception.get_parsed_command(), cm.exception.get_failed_command(), cm.exception.get_error_segment()))
		self.assertEqual(3, cm.exception.char_read)
		self.assertEqual('Invalid integer: !!t 你好 一二三<--', str(cm.exception))
		self.assertEqual('Invalid integer: !!t 你好 一二三<--', cm.exception.to_rtext().to_plain_text())
		self.assertEqual(ParseResult('你好', 2), Text('a').parse('你好 x'))
		self.assertEqual(ParseResult('a b', 5), QuotableText('a').parse('"a b" c'))
		with self.assertRaises(NumberOutOfRange) as cm:
			Integer('n').in_range(1, 5).parse('10 x')
		self.assertEqual((10, '1', '5'), cm.exception.get_error_data())
		self.assertEqual(2, cm.exception.char_read)
		with self.assertRaises(TextLengthOutOfRange) as cm:
			Text('n').at_max_length(2).parse('你好吗')
		self.assertEqual((3, '/', '2'), cm.exception.get_error_data())

	def test_custom_argument(self):
		result = []
		root = Literal('!!p').then(Point('p').runs(lambda src, ctx: result.append(ctx['p'])))
		run(root, '!!p 3,4')
		self.assertEqual([(3, 4)], result)
		with self.assertRaises(BadPoint) as cm:
			run(root, '!!p 3;4')
		self.assertEqual(('Bad point: !!p 3;4<--', '3;4', 3), (str(cm.exception), cm.exception.get_error_segment(), cm.exception.char_read))
		self.assertEqual('Point <p>', str(root.get_children()[0]))
		self.assertEqual("Point(name='p')", repr(root.get_children()[0]))

		# the node objects are kept by what they are children of
		gc.collect()
		run(root, '!!p 5,6')
		self.assertEqual((5, 6), result[-1])

		# the handlers are found with the classes of python
		caught = []
		root = Literal('!!p').then(
			Point('p').runs(lambda: None).
			on_error(BadPoint, lambda src, err, ctx: caught.append(('bad', type(err), ctx.command)), handled=True).
			on_error(InvalidInteger, lambda: caught.append('never'))
		).on_child_error(IllegalArgument, lambda src, err: caught.append(('child', err)))
		with self.assertRaises(BadPoint) as cm:
			run(root, '!!p x')
		self.assertEqual(('bad', BadPoint, '!!p x'), caught[0])
		self.assertEqual('child', caught[1][0])
		self.assertIs(cm.exception, caught[1][1])
		self.assertTrue(cm.exception.is_handled())
		self.assertEqual(2, len(caught))

	def test_inherited_argument(self):
		result = []
		root = Literal('!!e').then(Even('n').in_range(0, 10).runs(lambda src, ctx: result.append(ctx['n'])))
		run(root, '!!e 4')
		self.assertEqual([4], result)
		with self.assertRaises(IllegalArgument) as cm:
			run(root, '!!e 3')
		self.assertEqual('Not even: !!e 3<--', str(cm.exception))
		self.assertRaises(NumberOutOfRange, run, root, '!!e 12')
		self.assertRaises(InvalidInteger, run, root, '!!e x')
		self.assertEqual("Even(name='n', min=0, max=10)", repr(root.get_children()[0]))

	def test_errors_of_callbacks(self):
		class Broken(ArgumentNode):
			def parse(self, text):
				raise KeyError('oops')

		# an exception that is not a command error comes out as it is
		self.assertRaises(KeyError, run, Literal('a').then(Broken('b').runs(lambda: None)), 'a b')

		def bad_callback():
			raise ValueError('bad')

		with self.assertRaises(CallbackError) as cm:
			run(Literal('a').runs(bad_callback), 'a')
		self.assertIsInstance(cm.exception.exception, ValueError)
		self.assertEqual(('command callback', 'a'), (cm.exception.action, cm.exception.context.command))
		with self.assertRaises(CallbackError) as cm:
			run(Literal('a').requires(bad_callback).runs(lambda: None), 'a')
		self.assertEqual('requirements check', cm.exception.action)

		handled = []
		root = Literal('a').runs(lambda: None).on_error(UnknownArgument, lambda src, err: err.set_handled())
		with self.assertRaises(UnknownArgument) as cm:
			run(root, 'a b')
		self.assertTrue(cm.exception.is_handled())
		self.assertEqual([], handled)

	def test_node_operations(self):
		root = Literal('a')
		self.assertRaises(IllegalNodeOperation, root.suggests, lambda: [])
		self.assertRaises(TypeError, root.then, 'b')
		self.assertRaises(TypeError, root.runs, 'not callable')
		self.assertRaises(TypeError, root.on_error, ValueError, lambda: None)
		root.then(Literal('b'))
		self.assertRaises(IllegalNodeOperation, root.redirects, Literal('c'))
		redirected = Literal('d').redirects(root)
		self.assertRaises(IllegalNodeOperation, redirected.then, Literal('e'))
		self.assertTrue(root.has_children())
		self.assertFalse(Literal('x').has_children())

		self.assertEqual("Literal(literals={'a'})", repr(root))
		self.assertEqual("Literal 'a'", str(root))
		self.assertEqual("CountingLiteral(literals={'a'}, counter_key='k')", repr(CountingLiteral('a', 'k')))
		self.assertEqual('k', CountingLiteral('a', 'k').counter_key)
		self.assertEqual("Text(name='t', min_len=1, max_len=None)", repr(Text('t').at_min_length(1)))
		self.assertEqual('Integer <n> within [1, /]', str(Integer('n').at_min(1)))
		self.assertEqual('<n>', Integer('n')._get_usage())
		self.assertEqual('<number>', Integer('n', metavar='number')._get_usage())
		self.assertTrue(QuotableText('q').allow_empty().empty_allowed)

		lines = []
		Literal('a').then(Literal('b').then(Integer('n'))).then(Text('t')).print_tree(lines.append)
		self.assertEqual(["Literal 'a'", "├── Literal 'b'", '│   └── Integer <n>', '└── Text <t>'], lines)

	def test_accumulate_and_suggestions(self):
		result = []
		root = Literal('a').runs(lambda src, ctx: result.append(ctx.get('n')))
		root.then(Integer('n', accumulate=True).redirects(root))
		run(root, 'a 1 2 3')
		self.assertEqual([[1, 2, 3]], result)

		root = Literal('a').then(Text('t').suggests(lambda: ['x', 'yy'])).then(Literal('lit')).then(QuotableText('q').suggests(lambda src: ['p q']))
		suggestions = root._entry_generate_suggestions(Source(), 'a ')
		self.assertEqual({'lit', 'x', 'yy', '"p q"'}, {suggestion.suggest_input for suggestion in suggestions})
		self.assertEqual('<t>|<q>', suggestions.complete_hint)
		self.assertEqual({'a lit'}, {s.command for s in suggestions if s.suggest_input == 'lit'})
		self.assertEqual({'a '}, {s.existed_input for s in suggestions})

	def test_requirements(self):
		hit = []
		root = Literal('a').then(
			Literal('admin').requires(Requirements.has_permission(3), lambda src: 'no permission for {}'.format(type(src).__name__)).runs(lambda: hit.append(1))
		).then(
			Literal('console').requires(Requirements.is_console()).runs(lambda: hit.append(2))
		)
		run(root, 'a admin', Source(3))
		self.assertEqual([1], hit)
		with self.assertRaises(RequirementNotMet) as cm:
			run(root, 'a admin', Source(2))
		self.assertTrue(cm.exception.has_custom_reason())
		self.assertEqual('no permission for Source', cm.exception.get_reason())
		with self.assertRaises(RequirementNotMet) as cm:
			run(root, 'a console', Source(4))
		self.assertFalse(cm.exception.has_custom_reason())
		self.assertEqual('Requirement not met: a console<--', str(cm.exception))
		self.assertTrue(Source(2).has_permission(2))
		self.assertFalse(Source(2).has_permission_higher_than(2))
		self.assertFalse(Source().is_player or Source().is_console)

	def test_builder(self):
		calls = []
		builder = SimpleCommandBuilder()

		@builder.command('!!b list')
		@builder.command('!!b show <name>')
		def callback(source, context):
			calls.append(dict(context))

		builder.arg('name', QuotableText).suggests(lambda: ['one'])
		builder.literal('show').precondition(lambda src: src.has_permission(2))
		root = Literal('root')
		builder.add_children_for(root)
		run(root, 'root !!b list')
		run(root, 'root !!b show "a b"', Source(2))
		self.assertEqual([{}, {'name': 'a b'}], calls)
		self.assertRaises(RequirementNotMet, run, root, 'root !!b show x', Source(1))
		self.assertIs(builder.build()[0], builder.build()[0])
		self.assertIsNot(builder.build()[0], builder.build(use_cache=False)[0])
		lines = []
		builder.print_tree(lines.append)
		self.assertEqual("Literal '!!b'", lines[0])
		self.assertTrue(issubclass(SimpleCommandBuilder.Error, Exception))

		registered = []

		class Server:
			def register_command(self, node):
				registered.append(node)

		builder.register(Server())
		self.assertEqual(1, len(registered))
		self.assertIsInstance(registered[0], Literal)
