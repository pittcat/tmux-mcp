#!/bin/bash
# Fake tmux that hangs indefinitely (exec so killing this PID kills sleep too)
exec sleep 3600
