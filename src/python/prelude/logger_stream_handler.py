import logging


class _SyncWriteStream:
	"""
	What is written to it goes to the console in the way the output of MCDR does
	"""
	def write(self, s: str):
		_write_stdout(s)

	def flush(self):
		pass


class SyncStdoutStreamHandler(logging.StreamHandler):
	"""
	A stream handler that writes to the console in sync with the output of MCDR
	"""
	__sws = _SyncWriteStream()

	def __init__(self):
		super().__init__(type(self).__sws)

	@classmethod
	def write_direct(cls, s: str):
		cls.__sws.write(s)
