import functools
import sys
from abc import ABC, abstractmethod
from typing import Callable, Iterable


class CallbackError(Exception):
	"""
	An exception that a callback function of a command node raised
	"""
	def __init__(self, exception: Exception, context, action: str):
		self.exception = exception
		self.context = context.copy()
		self.action = action
		self.exc_info = sys.exc_info()

	@classmethod
	def builder(cls, context, action: str):
		return functools.partial(cls, context=context, action=action)


class CallbackInvoker(ABC):
	@abstractmethod
	def invoke_sync(self, func: Callable, args: Iterable):
		raise NotImplementedError()

	@abstractmethod
	def invoke_async(self, func: Callable, args: Iterable):
		raise NotImplementedError()


class DirectCallbackInvoker(CallbackInvoker):
	def invoke_sync(self, func: Callable, args: Iterable):
		return func(*args)

	def invoke_async(self, func: Callable, args: Iterable):
		raise RuntimeError(f'Async callback is not supported, func: {func}')
