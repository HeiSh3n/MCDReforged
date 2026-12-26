import enum


class InfoSource(int, enum.Enum):
	"""
	Sources where an :class:`Info` object comes from
	"""

	SERVER = 0
	"""From the standard output / standard error stream of the server"""

	CONSOLE = 1
	"""From input from console"""


class InfoActionFlag(enum.Flag):
	"""
	A flag variable controlling what actions MCDR will do next with an :class:`Info` object
	"""

	send_to_server = enum.auto()
	"""Send the content from console stdin to server stdin"""

	echo_to_console = enum.auto()
	"""Print the server output to the console stdout"""

	process = enum.auto()
	"""Allow subsequent info reactor processing, such as plugin event dispatching"""

	@classmethod
	def default(cls) -> 'InfoActionFlag':
		"""The default flag set that allows all actions to be performed"""
		return cls.send_to_server | cls.echo_to_console | cls.process

	@classmethod
	def hidden(cls) -> 'InfoActionFlag':
		"""Perform the subsequent actions silently, without echoing the server output to the console"""
		return cls.send_to_server | cls.process

	@classmethod
	def discarded(cls) -> 'InfoActionFlag':
		"""Discard the info object right now, no more future processing"""
		return cls(0)
