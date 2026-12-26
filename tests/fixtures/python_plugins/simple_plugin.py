from mcdreforged.api.all import *

NAME = __name__.split('.')[0]


def record(text: str):
	with open('events.log', 'a', encoding='utf8') as f:
		f.write(text + '\n')


# the module of a multi file plugin is imported when the plugin is ready: the listener is registered at once
@event_listener(MCDRPluginEvents.SERVER_STARTUP)
def decorated_startup(server: PluginServerInterface):
	record('{}:decorated_startup'.format(NAME))


def on_load(server: PluginServerInterface, old):
	record('{}:on_load:{}'.format(NAME, server.get_plugin_type(NAME).name))


def on_unload(server: PluginServerInterface):
	record('{}:on_unload'.format(NAME))
