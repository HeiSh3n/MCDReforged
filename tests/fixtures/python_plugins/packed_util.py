NAME = 'util'


def record(text: str):
	with open('events.log', 'a', encoding='utf8') as f:
		f.write(text + '\n')
