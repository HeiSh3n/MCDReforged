import asyncio
from typing import Optional


class AsyncRconConnection:
	"""
	The async version of :class:`RconConnection`: the connection does its work in another thread, and does not block the event loop
	"""
	def __init__(self, address: str, port: int, password: str, *, logger=None):
		self.__connection = RconConnection(address, port, password, logger=logger)
		self.config = self.__connection.config
		self.logger = logger
		self.command_lock = asyncio.Lock()

	async def __aenter__(self) -> 'AsyncRconConnection':
		success = await self.connect()
		if not success:
			raise RconAuthenticationFail('RCON authentication failed')
		return self

	async def __aexit__(self, exc_type, exc_val, exc_tb):
		await self.disconnect()

	async def connect(self) -> bool:
		"""
		Start a connection to the rcon server and try to log in. If login success it will return True, otherwise False
		"""
		return await asyncio.to_thread(self.__connection.connect)

	async def disconnect(self):
		"""
		Disconnect from the server
		"""
		await asyncio.to_thread(self.__connection.disconnect)

	async def send_command(self, command: str, max_retry_time: int = 3) -> Optional[str]:
		"""
		Send command to the rcon server

		:param command: The command you want to send to the server
		:param max_retry_time: The maximum retry time of the operation
		:return: The command execution result from the server, or None if *max_retry_time* retries exceeded
		"""
		async with self.command_lock:
			return await asyncio.to_thread(self.__connection.send_command, command, max_retry_time)
