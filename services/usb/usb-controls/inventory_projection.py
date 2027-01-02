"""Render a producer's inventory evidence without probing or changing a device."""

from collections.abc import Mapping


def _identity(value):
    if value is None or not (value == value):
        return False
    hash(value)
    return True


def _association(name, instances, associations):
    if name not in associations:
        return 'unlinked' if name in instances else 'not listed'
    if name in instances and associations[name] == instances[name]:
        return 'linked'
    return 'unresolved'


def project(order, instances=None, associations=None):
    """Return one row per name in the supplied order, not an access decision.

    `order` is a finite iterable of distinct, nonempty string names. The producer
    supplies complete, stable mappings for the same observation, keyed only by
    these names. Omit evidence if incomplete or changing: absent keys in valid
    mappings mean genuinely not listed. This function cannot verify stability.

    Instances map names to distinct, non-None, hashable identities with stable
    equality. Associations map names to target identities in the same domain,
    or None for an observed association whose target could not be resolved.
    A missing or different instance also leaves that association unresolved.
    Invalid evidence makes the whole observation unknown, never a partial list.
    """
    names = tuple(order)
    unknown = [dict(function=n, instance='unknown', association='unknown') for n in names]
    if not all(isinstance(n, str) and n for n in names) or len(set(names)) != len(names):
        return unknown
    if not isinstance(instances, Mapping) or not isinstance(associations, Mapping):
        return unknown
    try:
        instances, associations = dict(instances), dict(associations)
        if not (instances.keys() | associations.keys()) <= set(names):
            return unknown
        if not all(_identity(v) for v in instances.values()):
            return unknown
        if len(set(instances.values())) != len(instances):
            return unknown
        if not all(v is None or _identity(v) for v in associations.values()):
            return unknown
        return [dict(function=n, instance='observed' if n in instances else 'not listed',
                     association=_association(n, instances, associations)) for n in names]
    except Exception:
        # Producer-defined mappings, hashing and equality can fail on malformed data.
        return unknown
