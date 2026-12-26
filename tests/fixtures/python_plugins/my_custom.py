from mcdreforged.handler.impl import VanillaHandler
from mcdreforged.info_reactor.abstract_info_reactor import AbstractInfoReactor


class MyHandler(VanillaHandler):
	def get_name(self) -> str:
		return 'my_handler'


class MyReactor(AbstractInfoReactor):
	def react(self, info):
		if info.is_player:
			assert self.mcdr_server.MCDR
			with open('events.log', 'a', encoding='utf8') as f:
				f.write('reactor:{}:{}\n'.format(info.player, info.content))
