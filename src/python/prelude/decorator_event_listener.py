from typing import Callable, Optional, TypeVar, Union

_T = TypeVar('_T')


def event_listener(event: Union[PluginEvent, str], *, priority: Optional[int] = None) -> Callable[[_T], _T]:
	"""
	This decorator is used to register a custom event listener without involving :class:`PluginServerInterface`

	It accepts a single str or PluginEvent indicating the event you are listening to as parameter,
	and will register the function as the callback of the given listener

	It's highly suggested to use this decorator only in the entry point of your plugin
	so it can work correctly and register the event listener in the correct time

	:param event: The event to listen to
	:keyword priority: The priority of the event listener. If not provided, the default event listener priority will be used
	"""
	def wrapper(callback: _T) -> _T:
		ServerInterface.psi().register_event_listener(event, callback, priority)
		return callback
	if not isinstance(event, (PluginEvent, str)):
		raise TypeError('An event parameter is required')
	return wrapper
