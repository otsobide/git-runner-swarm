# Stands in for GitHub's REST API in the end-to-end tests, for the panel
# that is given an account on GitHub: it issues registration tokens,
# lists the runners a test has it list, removes them, and writes down
# everything it is asked, for the tests to read. No account, token or
# network is needed, and none is used.
FROM node:26-alpine
COPY server.mjs /server.mjs
USER node
EXPOSE 8080
CMD ["node", "/server.mjs"]
