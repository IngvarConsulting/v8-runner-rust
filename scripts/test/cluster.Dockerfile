FROM debian:bookworm-slim
COPY *.deb /tmp/
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends /tmp/*.deb && localedef -i ru_RU -f UTF-8 ru_RU.UTF-8
ENV PATH="/opt/pgpro/1c-17/bin:${PATH}" PGDATA=/tmp/data
USER postgres
CMD ["sh","-ec","umask 077; echo \"$POSTGRES_PASSWORD\" >/tmp/pw; initdb --locale=ru_RU.UTF-8 --auth-host=scram-sha-256 --auth-local=trust --pwfile=/tmp/pw; rm /tmp/pw; echo 'host all all all scram-sha-256' >>$PGDATA/pg_hba.conf; exec postgres -h '*'"]
