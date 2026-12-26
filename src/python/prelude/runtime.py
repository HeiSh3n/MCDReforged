"""
What the python runtime of MCDR needs python code for: importing the plugins, and the state of the interpreter
"""
import contextvars
import importlib
import importlib.util
import os
import sys

# the plugin that the current thread or task is working for
current_plugin = contextvars.ContextVar('mcdr_current_plugin', default=None)


def python_version() -> str:
	version = '{}.{}.{}'.format(sys.version_info.major, sys.version_info.minor, sys.version_info.micro)
	if sys.version_info.releaselevel != 'final':
		version += '-{}.{}'.format(sys.version_info.releaselevel, sys.version_info.serial)
	return version


def python_executable():
	"""
	The interpreter is embedded, so sys.executable is MCDR itself. This is the python program of the same installation
	"""
	venv = os.environ.get('VIRTUAL_ENV')
	candidates = []
	if os.name == 'nt':
		if venv:
			candidates.append(os.path.join(venv, 'Scripts', 'python.exe'))
		candidates.append(os.path.join(sys.base_prefix, 'python.exe'))
	else:
		if venv:
			candidates.append(os.path.join(venv, 'bin', 'python'))
		version = 'python{}.{}'.format(sys.version_info.major, sys.version_info.minor)
		candidates.append(os.path.join(sys.base_exec_prefix, 'bin', version))
		candidates.append(os.path.join(sys.base_exec_prefix, 'bin', 'python3'))
	for candidate in candidates:
		if os.path.isfile(candidate):
			return candidate
	return None


class _SyncStream:
	"""
	What is written to it goes to the console in the way the output of MCDR does
	"""
	def __init__(self, original, write):
		self._original = original
		self._write = write

	def write(self, s):
		self._write(s)
		return len(s)

	def flush(self):
		pass

	def __getattr__(self, name):
		return getattr(self._original, name)


def _install_mcdr_distribution():
	"""
	Upstream is a python package that is installed where its plugins run, and plugins name it in their requirements.
	Here it is not a package of the interpreter, so the interpreter is told that it is there, with the version of this port
	"""
	import importlib.metadata as im
	import re
	from mcdreforged.constants.core_constant import PACKAGE_NAME, VERSION_PYPI

	class McdrDistribution(im.Distribution):
		def read_text(self, filename):
			if filename == 'METADATA':
				return 'Metadata-Version: 2.1\nName: {}\nVersion: {}\n'.format(PACKAGE_NAME, VERSION_PYPI)
			return None

		def locate_file(self, path):
			raise FileNotFoundError(path)

	class McdrDistributionFinder(im.DistributionFinder):
		def find_spec(self, fullname, path=None, target=None):
			return None

		def find_distributions(self, context=im.DistributionFinder.Context()):
			name = context.name
			if name is None or re.sub(r'[-_.]+', '-', name).lower() == PACKAGE_NAME:
				yield McdrDistribution()

	if not any(type(finder).__name__ == McdrDistributionFinder.__name__ for finder in sys.meta_path):
		sys.meta_path.insert(0, McdrDistributionFinder())


def setup(write_stdout):
	"""
	Make the embedded interpreter look like the one that `python -m mcdreforged` runs on
	"""
	_install_mcdr_distribution()
	if len(getattr(sys, 'argv', [])) == 0 or sys.argv[0] == '':
		sys.argv = ['mcdreforged']
	executable = python_executable()
	if executable is not None:
		sys.executable = executable

	# the packages of the virtual environment that is activated
	venv = os.environ.get('VIRTUAL_ENV')
	if venv:
		if os.name == 'nt':
			site_dir = os.path.join(venv, 'Lib', 'site-packages')
		else:
			site_dir = os.path.join(venv, 'lib', 'python{}.{}'.format(sys.version_info.major, sys.version_info.minor), 'site-packages')
		if os.path.isdir(site_dir) and site_dir not in sys.path:
			import site
			site.addsitedir(site_dir)
			sys.path.remove(site_dir)
			sys.path.insert(0, site_dir)

	# what is in the working directory can be imported, like the custom handlers
	if '' not in sys.path and os.getcwd() not in sys.path:
		sys.path.insert(0, '')

	if not isinstance(sys.stdout, _SyncStream):
		sys.stdout = _SyncStream(sys.stdout, write_stdout)
	if not isinstance(sys.stderr, _SyncStream):
		sys.stderr = _SyncStream(sys.stderr, write_stdout)


def missing_packages(names):
	"""
	The python packages of the names that are not installed
	"""
	import importlib.metadata as im
	missing = []
	for name in names:
		try:
			im.distribution(name)
		except im.PackageNotFoundError:
			missing.append(name)
	return missing


def thread_stacks():
	"""
	What the threads are doing in python: (name, id, if python did not make the thread, lines of the stack)
	"""
	import threading
	import traceback
	threads = {thread.ident: thread for thread in threading.enumerate()}
	result = []
	for ident, frame in sys._current_frames().items():
		thread = threads.get(ident)
		lines = []
		for text in traceback.extract_stack(frame).format():
			lines.extend(filter(None, text.splitlines()))
		if thread is None:
			result.append(('<native thread>', ident, True, lines))
		else:
			result.append((thread.name, ident, isinstance(thread, (threading._DummyThread, threading._MainThread)), lines))
	return result


def load_class(path: str):
	"""
	:param path: the path to the class, e.g. mcdreforged.info_reactor.info.Info
	"""
	try:
		module_path, class_name = path.rsplit('.', 1)
	except ValueError:
		raise ImportError('Wrong path to a class: {}'.format(path)) from None
	module = importlib.import_module(module_path)
	try:
		return getattr(module, class_name)
	except AttributeError:
		raise ImportError('Class {!r} not found in package {!r}'.format(class_name, module_path)) from None


def import_solo(module_name: str, path: str):
	spec = importlib.util.spec_from_file_location(module_name, path)
	if spec is None:
		raise Exception('Failed to create module spec, module_name {!r} path {!r}'.format(module_name, path))
	if spec.loader is None:
		raise Exception('spec has no loader, module_name {!r} path {!r}'.format(module_name, path))
	module = importlib.util.module_from_spec(spec)
	if module is None:
		raise Exception('Failed to create module from spec {}, module_name {!r} path {!r}'.format(spec, module_name, path))
	spec.loader.exec_module(module)
	sys.modules[module_name] = module
	return module


def import_entrypoint(entrypoint: str):
	importlib.invalidate_caches()
	return importlib.import_module(entrypoint)


def remove_modules(name: str, with_children: bool):
	ok_list = []
	failed_list = []
	for module_name in list(sys.modules.keys()):
		if module_name == name or (with_children and module_name.startswith(name + '.')):
			if sys.modules.pop(module_name, None) is not None:
				ok_list.append(module_name)
			else:
				failed_list.append(module_name)
	return ok_list, failed_list


def add_search_path(path: str):
	sys.path.append(path)


def remove_search_path(path: str) -> bool:
	try:
		sys.path.remove(path)
	except ValueError:
		return False
	return True


def clean_zip_caches(plugin_path: str, search_path: str):
	import zipimport
	from pathlib import Path
	for path in list(sys.path_importer_cache.keys()):
		try:
			Path(path).relative_to(plugin_path)
		except ValueError:
			continue
		sys.path_importer_cache.pop(path, None)
	cache = getattr(zipimport, '_zip_directory_cache', {})
	cache.pop(search_path, None)


def release_file_occupation():
	try:
		from importlib.metadata import FastPath
		lru_func = FastPath.__new__
		if lru_func.cache_info().currsize == 0:
			return
		lru_func.cache_clear()
	except (ImportError, AttributeError):
		return
	import gc
	gc.collect()


def check_requirements(requirements: str):
	"""
	Check the requirement lines against the installed packages

	:return: what is not satisfied if there is something, and the warnings
	"""
	try:
		import packaging.requirements as pr
		import packaging.version as pv
	except ImportError:
		try:
			import pip._vendor.packaging.requirements as pr
			import pip._vendor.packaging.version as pv
		except ImportError:
			return None, ['The python package "packaging" is not available, the python requirements of the plugin are not checked']
	import importlib.metadata as im

	warnings = []
	for i, line in enumerate(requirements.splitlines()):
		line = line.split('#', 1)[0].strip()
		if len(line) == 0:
			continue
		try:
			req = pr.Requirement(line)  # InvalidRequirement
			dist = im.distribution(req.name)  # PackageNotFoundError
			version = pv.Version(dist.version)  # InvalidVersion
			if not req.specifier.contains(version, True):
				return 'version unsatisfied for required package {}: expect {}, but installed {}'.format(
					repr(req.name), repr(str(req.specifier)), repr(version)
				), warnings
		except pr.InvalidRequirement as e:
			warnings.append('Invalid / Unsupported requirement declaration {} in line {}:'.format(repr(line), i + 1))
			for err_line in str(e).splitlines():
				warnings.append('    {}'.format(err_line))
		except im.PackageNotFoundError as e:
			return 'required package {} not installed'.format(repr(str(e))), warnings
		except pv.InvalidVersion as e:
			return 'installed package {} version {} does not conform to PEP 440: {}'.format(
				repr(req.name), repr(dist.version), e
			), warnings
	return None, warnings
