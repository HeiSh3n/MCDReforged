from abc import ABC, abstractmethod


class AbstractInfoReactor(ABC):
	"""
	The base class of the info reactors that the configuration of MCDR names with ``custom_info_reactors``

	:param mcdr_server: Where upstream gives its internal server object, the :class:`ServerInterface` is given here
	"""
	def __init__(self, mcdr_server):
		self.mcdr_server = mcdr_server

	@abstractmethod
	def react(self, info):
		raise NotImplementedError()

	def on_server_start(self):
		pass

	def on_server_stop(self):
		pass
