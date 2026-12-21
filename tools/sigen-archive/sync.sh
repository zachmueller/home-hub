#!/bin/sh
# Copies part of the old logger's S3 archive to this machine, read-only.
#
#   tools/sigen-archive/sync.sh [--dryrun] manifests
#   tools/sigen-archive/sync.sh [--dryrun] DAY...
#
# DAY is a date prefix in the old logger's file names, which are in the Pi's
# local time: 20261103 for one day, 202611 for a month. `manifests` copies
# every daily manifest and no data (they're a few kB each).
#
# The bucket and prefix come from .env (SIGEN_ARCHIVE_BUCKET and
# SIGEN_ARCHIVE_PREFIX), and the login from the AWS profile in AWS_PROFILE.
# Files go to SIGEN_ARCHIVE_DIR, by default ../data/sigen-archive next to the
# repo, which is never committed.
#
# The only AWS call this makes is `aws s3 sync` from the archive prefix to
# the local folder. It never deletes anything, here or in S3.
set -eu

cd "$(dirname "$0")/../.."

[ -f .env ] || { echo "sync: no .env (run \`make .env\`)" >&2; exit 1; }
set -a
. ./.env
set +a

profile=${AWS_PROFILE:-solar}
bucket=${SIGEN_ARCHIVE_BUCKET:-}
prefix=${SIGEN_ARCHIVE_PREFIX:-}
dest=${SIGEN_ARCHIVE_DIR:-../data/sigen-archive}

case "$bucket" in
    "" | example-bucket) echo "sync: set SIGEN_ARCHIVE_BUCKET in .env" >&2; exit 1 ;;
esac
# The archive tools only decode the block plan 08c047b8, so a prefix for any
# other plan is a mistake.
case "$prefix" in
    */plan=08c047b8/) ;;
    *) echo "sync: SIGEN_ARCHIVE_PREFIX in .env must end with plan=08c047b8/" >&2; exit 1 ;;
esac

dryrun=
if [ "${1:-}" = --dryrun ]; then
    dryrun=--dryrun
    shift
fi
[ $# -gt 0 ] || { sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//' >&2; exit 2; }

# Build the filters: exclude everything, then include what was asked for.
set -- "$@" END
for arg; do
    shift
    case "$arg" in
        END) break ;;
        manifests) set -- "$@" --include '*.manifest.json' ;;
        [0-9][0-9][0-9][0-9][0-9][0-9] | [0-9][0-9][0-9][0-9][0-9][0-9][0-9][0-9])
            set -- "$@" --include "sigen-$arg*" ;;
        *) echo "sync: not a date prefix (YYYYMM or YYYYMMDD): $arg" >&2; exit 2 ;;
    esac
done

mkdir -p "$dest"
echo "sync: s3://<archive>/$prefix -> $dest" >&2
status=0
aws s3 sync "s3://$bucket/$prefix" "$dest" \
    --profile "$profile" --exclude '*' "$@" $dryrun --no-progress || status=$?
if [ "$status" -ne 0 ]; then
    echo "sync: aws s3 sync failed. If the SSO session has expired, run" >&2
    echo "      aws sso login --profile $profile" >&2
    exit "$status"
fi
