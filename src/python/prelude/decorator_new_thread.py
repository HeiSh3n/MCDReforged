import functools
import inspect
import threading
from typing import Optional, Callable, Iterable, Generic, Any, TypeVar

__all__ = [
	'new_thread',
	'FunctionThread'
]

_T = TypeVar('_T')


class FunctionThread(threading.Thread, Generic[_T]):
	"""
	A Thread subclass which is used in decorator :func:`new_thread` to wrap a synchronized function call
	"""
	__NONE: Any = object()

	def __init__(self, target: Callable[..., _T], name: Optional[str], args: Iterable = (), kwargs: Optional[dict] = None):
		super().__init__(target=target, args=args, kwargs=kwargs, name=name, daemon=True)
		self.__return_value: _T = self.__NONE
		self.__error: Optional[Exception] = None

		def wrapped_target(*args_, **kwargs_):
			try:
				self.__return_value = target(*args_, **kwargs_)
			except Exception as e:
				self.__error = e
				raise e from None

		self._target = wrapped_target

	def get_return_value(self, block: bool = False, timeout: Optional[float] = None) -> _T:
		"""
		Get the return value of the original function

		If an exception has occurred during the original function call, the exception will be risen again here

		:param block: If it should join the thread before getting the return value to make sure the function invocation finishes
		:param timeout: The maximum timeout for the thread join
		:raise RuntimeError: If the thread is still alive when getting return value. Might be caused by ``block=False``
			while the thread is still running, or thread join operation times out
		:return: The return value of the original function
		"""
		if block:
			self.join(timeout)
		if self.__return_value is self.__NONE:
			if self.is_alive():
				raise RuntimeError('The thread is still running')
			if self.__error is None:
				raise AssertionError()
			raise self.__error
		return self.__return_value


def new_thread(arg=None, /):
	"""
	This is a one line solution to make your function executes in parallels.
	When decorated with this decorator, functions will be executed in a new daemon thread

	The return value of the decorated function is changed to the ``Thread`` object that executes this function

	The decorated function has 1 extra field:

	* ``original`` field: The original undecorated function

	:param arg: A :class:`str`, the name of the thread
	"""
	def wrapper(func):
		@functools.wraps(func)  # to preserve the origin function information
		def wrap(*args, **kwargs) -> FunctionThread:
			thread = FunctionThread(target=func, args=args, kwargs=kwargs, name=thread_name)
			thread.start()
			return thread
		wrap.__signature__ = inspect.signature(func)
		wrap.original = func
		return wrap

	# Directly use @new_thread without ending brackets case, e.g. @new_thread
	if arg is not None and callable(arg):
		thread_name = None
		return wrapper(arg)
	# Use @new_thread with ending brackets case, e.g. @new_thread('A'), @new_thread()
	else:
		thread_name = arg
		return wrapper
