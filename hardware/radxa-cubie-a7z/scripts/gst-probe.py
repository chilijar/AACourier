#!/usr/bin/env python3
"""Run a bounded GStreamer pipeline with the board's runtime libraries."""
import argparse
import ctypes as c
import json
import time


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('pipeline')
    parser.add_argument('--timeout', type=int, default=30)
    args = parser.parse_args()
    gst = c.CDLL('libgstreamer-1.0.so.0')
    glib = c.CDLL('libglib-2.0.so.0')
    gst.gst_init(None, None)
    gst.gst_parse_launch.argtypes = [c.c_char_p, c.POINTER(c.c_void_p)]
    gst.gst_parse_launch.restype = c.c_void_p
    gst.gst_element_get_bus.argtypes = [c.c_void_p]
    gst.gst_element_get_bus.restype = c.c_void_p
    gst.gst_element_set_state.argtypes = [c.c_void_p, c.c_int]
    gst.gst_bus_timed_pop_filtered.argtypes = [c.c_void_p, c.c_uint64, c.c_uint]
    gst.gst_bus_timed_pop_filtered.restype = c.c_void_p
    gst.gst_message_parse_error.argtypes = [c.c_void_p, c.POINTER(c.c_void_p), c.POINTER(c.c_void_p)]
    gst.gst_mini_object_unref.argtypes = [c.c_void_p]
    gst.gst_object_unref.argtypes = [c.c_void_p]
    glib.g_error_free.argtypes = [c.c_void_p]
    glib.g_free.argtypes = [c.c_void_p]

    class Error(c.Structure):
        _fields_ = [('domain', c.c_uint), ('code', c.c_int), ('message', c.c_char_p)]

    def error_text(error):
        return c.cast(error, c.POINTER(Error)).contents.message.decode(errors='replace')

    error = c.c_void_p()
    pipe = gst.gst_parse_launch(args.pipeline.encode(), c.byref(error))
    if error.value:
        text = error_text(error)
        glib.g_error_free(error)
        if pipe:
            gst.gst_object_unref(pipe)
        raise SystemExit(text)
    if not pipe:
        raise SystemExit('No pipeline')
    bus = gst.gst_element_get_bus(pipe)
    start = time.monotonic()
    result = {'pipeline': args.pipeline}
    message = None
    try:
        if gst.gst_element_set_state(pipe, 4) == 0:
            raise RuntimeError('Pipeline failed to start')
        message = gst.gst_bus_timed_pop_filtered(bus, args.timeout * 10**9, 1 | 2)
        if not message:
            raise TimeoutError('Pipeline did not finish')
        # ERROR messages carry a GError. EOS has a different structure, so use
        # the public message type name rather than reading native struct fields.
        gst.gst_message_get_structure.argtypes = [c.c_void_p]
        gst.gst_message_get_structure.restype = c.c_void_p
        gst.gst_structure_get_name.argtypes = [c.c_void_p]
        gst.gst_structure_get_name.restype = c.c_char_p
        structure = gst.gst_message_get_structure(message)
        if structure and gst.gst_structure_get_name(structure) == b'GstMessageError':
            debug = c.c_void_p()
            gst.gst_message_parse_error(message, c.byref(error), c.byref(debug))
            text = error_text(error)
            glib.g_error_free(error)
            if debug.value:
                text += ' ' + c.cast(debug, c.c_char_p).value.decode(errors='replace')
                glib.g_free(debug)
            raise RuntimeError(text)
        result['eos'] = True
    finally:
        result['elapsed_seconds'] = round(time.monotonic() - start, 4)
        gst.gst_element_set_state(pipe, 1)
        if message:
            gst.gst_mini_object_unref(message)
        gst.gst_object_unref(bus)
        gst.gst_object_unref(pipe)
        print(json.dumps(result), flush=True)


if __name__ == '__main__':
    main()
