"""
Generates resolver_cases.json: random plugin catalogues and requirements, with what upstream resolves them to.

It runs the dependency resolver of upstream (mcdreforged/plugin/installer/dependency_resolver.py) on resolvelib,
so the Rust port can be tested against it. The python code of upstream is not in this branch, so it is given
the root of a checkout of upstream (v2.16.3):

    python tests/fixtures/installer/gen_resolver_cases.py path/to/upstream/MCDReforged

resolvelib is taken from pip if it is not installed. The rest of MCDR is not imported, only the modules that the
resolver needs.
"""
import importlib.util
import json
import random
import sys
import types
from pathlib import Path

if len(sys.argv) != 2 or not (Path(sys.argv[1]) / 'mcdreforged' / 'plugin' / 'installer' / 'dependency_resolver.py').is_file():
	sys.exit('Usage: gen_resolver_cases.py <root of a checkout of upstream MCDReforged>')
ROOT = Path(sys.argv[1]).resolve()

try:
	import resolvelib
except ImportError:
	import pip._vendor.resolvelib as resolvelib
	import pip._vendor.resolvelib.resolvers as resolvelib_resolvers
	sys.modules['resolvelib'] = resolvelib
	sys.modules['resolvelib.resolvers'] = resolvelib_resolvers


def stub(name: str, **attrs):
	module = types.ModuleType(name)
	module.__path__ = []
	module.__dict__.update(attrs)
	sys.modules[name] = module


def load(name: str, path: str):
	spec = importlib.util.spec_from_file_location(name, ROOT / path)
	module = importlib.util.module_from_spec(spec)
	sys.modules[name] = module
	spec.loader.exec_module(module)
	return module


for package in ['mcdreforged', 'mcdreforged.plugin', 'mcdreforged.plugin.installer', 'mcdreforged.plugin.meta']:
	stub(package)
stub('mcdreforged.plugin.installer.meta_holder', MetaRegistry=object)
stub('mcdreforged.plugin.installer.types', PluginId=str, PluginResolution=dict, PackageRequirements=list)
stub('mcdreforged.plugin.meta.schema', PluginMetadataJsonModel=object)
load('mcdreforged.plugin.meta.version', 'mcdreforged/plugin/meta/version.py')
resolver_module = load('mcdreforged.plugin.installer.dependency_resolver', 'mcdreforged/plugin/installer/dependency_resolver.py')

PluginDependencyResolver = resolver_module.PluginDependencyResolver
PluginDependencyResolverArgs = resolver_module.PluginDependencyResolverArgs
PluginRequirement = resolver_module.PluginRequirement
Version = sys.modules['mcdreforged.plugin.meta.version'].Version
VersionRequirement = sys.modules['mcdreforged.plugin.meta.version'].VersionRequirement

VERSIONS = ['3.0.0', '3.0.0-beta.1', '2.1.0', '2.0.1', '2.0.0', '1.2.0', '1.1.0', '1.0.1', '1.0.0', '0.9.0']
OPERATORS = ['>=', '>=', '>', '<', '<=', '==', '^', '~', '']


class Release:
	def __init__(self, dependencies: dict):
		self.dependencies = dependencies
		self.requirements = []


class Plugin:
	def __init__(self, releases: dict):
		self.releases = releases


class Registry:
	def __init__(self, plugins: dict):
		self.plugins = plugins


class ConflictCounter(resolvelib.BaseReporter):
	def __init__(self):
		self.conflicts = 0

	def resolving_conflicts(self, causes):
		self.conflicts += 1


def random_requirement(rnd: random.Random) -> str:
	# mostly lower bounds, so that there is often something to resolve to, after some conflicts
	kind = rnd.random()
	if kind < 0.25:
		return ''
	if kind < 0.65:
		return '>=' + rnd.choice(VERSIONS[3:])
	if kind < 0.75:
		return rnd.choice(['<', '<=']) + rnd.choice(VERSIONS[:5])
	if kind < 0.87:
		return rnd.choice(['^', '~', '>']) + rnd.choice(VERSIONS)
	if kind < 0.92:
		return '==' + rnd.choice(VERSIONS)
	return rnd.choice(['1.x', '2.*', '>=1.0.0 <2.0.0', '>1.0.0 <=2.1.0', '>=2.0.0 <3.0.0'])


def make_case(rnd: random.Random) -> dict:
	plugin_count = rnd.randint(1, 9)
	ids = ['p{}'.format(i) for i in range(plugin_count)]
	rnd.shuffle(ids)
	dependency_rate = rnd.choice([0.2, 0.5, 0.8, 1.0])

	plugins = []
	for plugin_id in ids:
		# the newest ones first, as the catalogue has them. Sometimes they are not sorted
		versions = [v for v in VERSIONS if rnd.random() < 0.5] or [rnd.choice(VERSIONS)]
		if rnd.random() < 0.1:
			rnd.shuffle(versions)
		releases = []
		for version in versions:
			dependencies = []
			if rnd.random() < dependency_rate:
				others = [i for i in ids if i != plugin_id]
				if rnd.random() < 0.05:
					others.append('missing')
				for dependency_id in rnd.sample(others, min(len(others), rnd.randint(1, 3))):
					dependencies.append([dependency_id, random_requirement(rnd)])
			releases.append([version, dependencies])
		plugins.append([plugin_id, releases])

	requirements = []
	root_ids = rnd.sample(ids, rnd.randint(1, min(4, plugin_count)))
	if rnd.random() < 0.05:
		root_ids.append('missing')
	if rnd.random() < 0.1:
		root_ids.append(rnd.choice(root_ids))
	for plugin_id in root_ids:
		preferred = rnd.choice(VERSIONS) if rnd.random() < 0.3 else None
		requirements.append([plugin_id, random_requirement(rnd), preferred])

	return {'plugins': plugins, 'requirements': requirements, 'ignore_dependencies': rnd.random() < 0.08}


def resolve(case: dict) -> dict:
	registry = Registry({
		plugin_id: Plugin({version: Release(dict(dependencies)) for version, dependencies in releases})
		for plugin_id, releases in case['plugins']
	})
	requirements = [
		PluginRequirement(plugin_id, VersionRequirement(requirement), Version(preferred) if preferred is not None else None)
		for plugin_id, requirement, preferred in case['requirements']
	]
	reporter = ConflictCounter()
	try:
		result = PluginDependencyResolver(registry).resolve(
			requirements,
			args=PluginDependencyResolverArgs(ignore_dependencies=case['ignore_dependencies']),
			reporter=reporter,
		)
	except RecursionError:
		# resolvelib does not end when it builds the result of plugins that depend on each other in a circle
		return {'recursion_error': True, 'conflicts': reporter.conflicts}
	if isinstance(result, resolvelib.ResolutionImpossible):
		causes = [[str(cause.requirement), None if cause.parent is None else str(cause.parent)] for cause in result.causes]
		outcome = {'impossible': causes, 'error': str(result)}
	elif isinstance(result, resolvelib.ResolutionTooDeep):
		outcome = {'too_deep': result.round_count, 'error': str(result)}
	elif isinstance(result, Exception):
		raise result
	else:
		outcome = {'resolution': [[plugin_id, str(version)] for plugin_id, version in result.items()]}
	outcome['conflicts'] = reporter.conflicts
	return outcome


def main():
	rnd = random.Random(20240314)
	cases = []
	while len(cases) < 300:
		case = make_case(rnd)
		case['result'] = resolve(case)
		# keep fewer of the cases that end right away, with a resolution or without one
		if case['result']['conflicts'] == 0 and rnd.random() < (0.7 if 'resolution' in case['result'] else 0.9):
			continue
		cases.append(case)

	output = Path(__file__).with_name('resolver_cases.json')
	with open(output, 'w', encoding='utf8', newline='\n') as f:
		f.write('[\n' + ',\n'.join(json.dumps(case, separators=(',', ':')) for case in cases) + '\n]\n')
	count = lambda key: sum(1 for case in cases if key in case['result'])
	print('resolvelib', resolvelib.__version__)
	print('cases: {}, resolved: {}, impossible: {}, too deep: {}, recursion error: {}, with conflicts: {}, max conflicts: {}'.format(
		len(cases), count('resolution'), count('impossible'), count('too_deep'), count('recursion_error'),
		sum(1 for case in cases if case['result']['conflicts'] > 0), max(case['result']['conflicts'] for case in cases),
	))
	print('resolved after conflicts: {}'.format(sum(1 for case in cases if case['result']['conflicts'] > 0 and 'resolution' in case['result'])))


if __name__ == '__main__':
	main()
