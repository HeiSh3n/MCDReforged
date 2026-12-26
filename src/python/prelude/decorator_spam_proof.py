import functools
import inspect
from threading import RLock
from typing import Callable, Optional

__all__ = [
	'spam_proof'
]


def spam_proof(arg=None, /, *, lock_class: Callable = RLock, skip_callback: Optional[Callable] = None):
	"""
	Use a lock to protect the decorated function from being invoked on multiple threads at the same time

	If a multiple-invocation happens, only the first invocation can be executed normally, other invocations
	will be skipped

	The return value of the decorated function is modified into a bool, indicating if this invocation is executed normally

	The decorated function has 2 extra fields:

	- ``original`` field: stores the original undecorated function
	- ``lock`` field: stores the lock object used in the spam proof logic

	:keyword lock_class: The type of the lock. It can be :class:`threading.Lock` or :class:`threading.RLock` (default)
	:keyword skip_callback: (optional) The callback function that will be invoked with all parameters of the decorated function
		when the invocation is skipped
	"""
	def wrapper(func):
		@functools.wraps(func)  # to preserve the origin function information
		def wrap(*args, **kwargs) -> bool:
			acquired = lock.acquire(blocking=False)
			if acquired:
				try:
					func(*args, **kwargs)
				finally:
					lock.release()
			else:
				if skip_callback is not None:
					skip_callback(*args, **kwargs)
			return acquired
		wrap.__signature__ = inspect.signature(func)
		lock = lock_class()
		wrap.original = func
		wrap.lock = lock
		return wrap

	# Directly use @spam_proof without ending brackets case, e.g. @spam_proof
	if arg is not None:
		return wrapper(arg)
	# Use @spam_proof with ending brackets case, e.g. @spam_proof()
	else:
		return wrapper
