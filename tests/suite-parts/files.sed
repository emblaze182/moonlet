# os.getenv: a script learns nothing of the host's environment.
8s/^/-- /
# io's files and standard streams, not in moonlet. What is left tests
# os.date, os.time, os.clock and os.difftime.
10,12s/^/-- /
26,780s/^/-- /
# The date printed through io.write at the end.
937,951s/^/-- /
