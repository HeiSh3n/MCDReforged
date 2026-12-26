from typing import Callable


class Requirements:
	"""
	A tool class providing several requirement tester constructors
	"""
	@classmethod
	def has_permission(cls, level: int) -> Callable:
		"""
		Check if the command source has enough permission level
		"""
		def callback(source) -> bool:
			return source.has_permission(level)
		return callback

	@classmethod
	def is_player(cls) -> Callable:
		"""
		Check if the command source is a player command source
		"""
		def callback(source) -> bool:
			return source.is_player
		return callback

	@classmethod
	def is_console(cls) -> Callable:
		"""
		Check if the command source is a console command source
		"""
		def callback(source) -> bool:
			return source.is_console
		return callback

	@classmethod
	def argument_exists(cls, arg_name: str) -> Callable:
		"""
		Check if the given argument has been assigned in current command context
		"""
		def callback(_source, context: dict) -> bool:
			return arg_name in context
		return callback
