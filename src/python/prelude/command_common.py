from typing import List, Iterable, Dict, Any, Optional, NamedTuple


class ParseResult(NamedTuple):
	"""
	The result of the parsing of an argument node: the value, and how many characters got read
	"""
	value: Optional[Any]
	char_read: int


class CommandSuggestions(list):
	def __init__(self, *args, **kwargs):
		super().__init__(*args, **kwargs)
		self.complete_hint: Optional[str] = None

	def extend(self, __iterable: Iterable) -> None:
		super().extend(__iterable)
		if isinstance(__iterable, CommandSuggestions):
			self.complete_hint = self.complete_hint or __iterable.complete_hint


class CommandContext(Dict[str, Any]):
	"""
	A CommandContext object stores the information of the command parsing process. It is a dict:
	the name of an argument node and its parsed result are stored as a key-value pair
	"""
	def __init__(self, source, command: str):
		super().__init__()
		self.__source = source
		self.__command = command
		self.__cursor = 0
		self.__node_path: list = []

	def copy(self) -> 'CommandContext':
		copied = CommandContext(self.source, self.command)
		copied.update(self)
		copied.__cursor = self.__cursor
		copied.__node_path = self.__node_path.copy()
		return copied

	@property
	def source(self):
		"""
		The command source that triggers this command
		"""
		return self.__source

	@property
	def command(self) -> str:
		"""
		The complete command string that is being parsed
		"""
		return self.__command

	@property
	def command_read(self) -> str:
		"""
		The already parsed command
		"""
		return self.__command[:self.__cursor]

	@property
	def command_remaining(self) -> str:
		"""
		The remaining unparsed command
		"""
		return self.__command[self.__cursor:]

	@property
	def cursor(self) -> int:
		"""
		The index that separates the parsed part and the unparsed part of the command
		"""
		return self.__cursor

	@property
	def node_path(self) -> list:
		"""
		The path of visited nodes
		"""
		return self.__node_path
