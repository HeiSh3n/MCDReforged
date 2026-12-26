import logging
import threading
from typing import Any, Dict, Optional


class _McdrHandler(logging.Handler):
	"""
	Gives the records to the logger of MCDR, which writes them to the console and to the log file
	"""
	def __init__(self, plugin_id: Optional[str]):
		super().__init__()
		self.plugin_id = plugin_id

	def emit(self, record: logging.LogRecord):
		try:
			message = record.getMessage()
			if record.exc_info and not record.exc_text:
				record.exc_text = logging.Formatter().formatException(record.exc_info)
			if record.exc_text:
				message += '\n' + record.exc_text
			if record.stack_info:
				message += '\n' + record.stack_info
			_emit(self.plugin_id, record.levelno, message, record.threadName)
		except Exception:
			self.handleError(record)


class MCDReforgedLogger(logging.Logger):
	"""
	The logger of MCDR itself, and of the plugins
	"""
	DEFAULT_NAME = _NAME_SHORT
	ROTATE_DAY_COUNT = 7

	__instances: Dict[Optional[str], 'MCDReforgedLogger'] = {}
	__create_lock = threading.RLock()

	def __init__(self, name: str, plugin_id: Optional[str] = None):
		super().__init__(name)
		self.setLevel(logging.INFO)
		self.__plugin_id = plugin_id
		self.console_handler = _McdrHandler(plugin_id)
		self.addHandler(self.console_handler)

	@classmethod
	def get(cls, plugin_id: Optional[str] = None) -> 'MCDReforgedLogger':
		with cls.__create_lock:
			logger = cls.__instances.get(plugin_id)
			if logger is None:
				name = _PACKAGE_NAME
				if plugin_id:
					name += '-plugin-' + plugin_id
				logger = cls.__instances[plugin_id] = MCDReforgedLogger(name, plugin_id)
			return logger

	def reset(self):
		self.setLevel(logging.INFO)

	def set_debug_options(self, debug_options: Dict[str, bool]):
		# the debug options are the ones of the config of MCDR
		pass

	@classmethod
	def should_log_debug(cls, option: Any = None) -> bool:
		if option is not None:
			option = getattr(option, 'name', option)
		return _should_log_debug(option)

	def mdebug(self, msg: Any, *args, option: Any = None, no_check: bool = False, stacklevel: int = 1):
		if no_check or self.isEnabledFor(logging.DEBUG) or self.should_log_debug(option):
			self._log(logging.DEBUG, msg, args, stacklevel=stacklevel)

	def debug(self, msg: Any, *args, **kwargs):
		if self.isEnabledFor(logging.DEBUG) or self.should_log_debug():
			self._log(logging.DEBUG, msg, args, **kwargs)
