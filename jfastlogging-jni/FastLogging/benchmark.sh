env MAVEN_OPTS="-Djava.library.path=$PWD/lib" \
  mvn exec:java -Dexec.mainClass="org.logging.benchmarks.BenchmarksFastLoggingRs"
env MAVEN_OPTS="-Djava.library.path=$PWD/lib" \
  mvn exec:java -Dexec.mainClass="org.logging.benchmarks.BenchmarksLog4j2"
env MAVEN_OPTS="-Djava.library.path=$PWD/lib" \
  mvn exec:java -Dexec.mainClass="org.logging.benchmarks.BenchmarksLog4j"
