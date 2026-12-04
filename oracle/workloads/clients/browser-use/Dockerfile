FROM python@sha256:191083cdf6c7bda8c76158983163ead5d5cf7b77cf3033e805bb0f5296f51b4b
COPY --from=oci.17166969.xyz/owned-tools@sha256:df23a1a8a44386afea9a5c5325809f2dfb4c6657021a7c8eb839a435354015cb /opt/laputa/git /opt/laputa/git
ENV PATH=$PATH:/opt/laputa/git/bin
RUN python -m pip install --no-cache-dir 'git+https://github.com/browser-use/browser-use@070be98109c03f04a95f704533e8f6e9868d0525'
