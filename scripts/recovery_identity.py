"""Exact recovery identities from git filter-repo's commit-map (old -> new)."""
from typing import NamedTuple


class Identity(NamedTuple):
    source: str  # rewritten Git object used by source builds
    embedded: str  # immutable pre-rewrite binary identity, without -compat


PINS = {
    "vanilla": Identity(
        "8e0a41016c4fcc75f8e8f6399477959e7b1f7171", "60c41ff51b9b46b067003f81ae282f5b074ee3b3"),
    "v0.3.1": Identity(
        "d1b0f60b5e0c0c0e92daaabef935301cd79ba0b9", "7cfffb65796f616287cb91b2c93e633e6a16eb4e"),
    "v0.4.5": Identity(
        "8b9564b81f632c6fa476c49a1636c73d5ca8d7c0", "3584f82ce27c75a38d81ac0caab4c49b225124fd"),
    "v0.4.13": Identity(
        "f8c27a2537e141246249167fe16cdd4c0903b163", "8b5b5b44634836565902c6146f0619012b340619"),
    "v0.4.14": Identity(
        "b8bfcb3dd492b1ac5586c533cd1460b49b6b33bd", "999bb4273670e97168f9fd924d65a6edd97f05b6"),
    "v0.4.15": Identity(
        "4310ad9c80e17108e10113555670889950865ecc", "3a5186889397531c66db0e506ef34f2fa0310890"),
    "v0.4.16": Identity(
        "d1f2c0bfce7d769cf85e5dd762099e6d83b21c7b", "7587336ae91587564c4ccf6a2a307afbd25daa4d"),
    "v0.4.17": Identity(
        "d4f0d5897f09fc10f6add1fc4471481993494011", "3377cf9c571cf00bb66179d60d7b0390e77c7d42"),
    "v0.4.18": Identity(
        "d248b8ce5367dc50bacf83160eb6524e49be5f86", "01e85a1b863873c30935ce7277ffd6ee89816312"),
    "v0.4.19": Identity(
        "6bd31e6aa2b749ef6c5112fd947bca8285e351fe", "34ae3704d1d094c9df7f25bd4e6e83dfdc879c52"),
    "v0.4.20": Identity(
        "51253b8bbeced61bbee5ecc2ded6bb101b05ec39", "c951c472774633873d95a4acb2f0a14de6522510"),
    "v0.4.21": Identity(
        "f9e6ee27ac7dad8d00eed192c0ec8949ba2f68fe", "14b3472a4490ddab129e87f65423619cadef8cb7"),
}


def require_pair(release, source, embedded):
    if release not in PINS or PINS[release] != Identity(source, embedded):
        raise ValueError(f"unreviewed recovery identity for {release}")


if __name__ == "__main__":
    import sys

    # Only these three bases have reviewed fallback build paths.
    _, key = sys.argv
    if key not in ("vanilla", "v0.3.1", "v0.4.5"):
        sys.exit("unknown fallback base")
    print(PINS[key].source)
