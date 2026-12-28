# From the repository root, run `make -C demo/asciinema tests`.
# The default needs Python 3, POSIX tools and Cargo with Rust 2024 support.
# All projects, including the deliberately failing test, run in scratch space.
#
# On Linux x86-64, `verify` also needs the pinned tools and the installed
# checker from this checkout. See the proof setup in the repository README.
# The capture compares packet.rs with each verifier input byte for byte.
#
# Evidence and selected command output
# https://github.com/gosuda/verificable/actions/runs/52274100379
# https://api.github.com/repos/gosuda/verificable/check-runs/161657969428/annotations

.PHONY: tests verify play

tests:
	python3 capture.py --tests-only

verify:
	python3 capture.py

play:
	asciinema play verificable.cast
