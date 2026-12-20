#!/usr/bin/python3
"""Upgrade shim for existing per-user XDG entries and pre-Tauri updaters."""
import os
import sys

binary = '/usr/lib/mini-remote/mini-remote'
os.execv(binary, [binary, *sys.argv[1:]])
